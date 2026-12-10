//! Stored project technologies: `.icstudio/technology/<name>.lef` LEF libraries.
//!
//! A stored technology is keyed by an explicit name, so `save_new`, `open`,
//! and `list` round trip without aliasing. Names use the same restricted
//! components layouts use (`[A-Za-z0-9_.-]`, 1..=128 bytes, never `.` or
//! `..`), which keeps every store operation inside the technology directory.
//!
//! The stored bytes are the canonical re-emission of the parsed library
//! ([`write_lef`] output), not the original file text the library was parsed
//! from.
//!
//! Bounds: this is storage only. Nothing attaches a stored technology to
//! any library or cell yet, and there is no revisioning: storing is
//! create-only ([`TechnologyStore::save_new`] refuses to clobber an existing
//! technology), so updating a stored technology is a future
//! revision-checked slice.

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::lefdef::{LefDefError, LefLibrary, parse_lef, write_lef};
use crate::names::ProjectNames;
use crate::store::{STATE_DIRECTORY, replace_atomic};

/// Directory under `.icstudio` holding stored technologies.
pub const TECHNOLOGIES_DIRECTORY: &str = "technology";
/// File extension of a stored LEF library.
pub const LEF_EXTENSION: &str = "lef";

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Error opening, validating, or writing a stored technology.
///
/// This follows the neighbouring [`crate::LayoutStoreError`] conventions: io
/// failures, invalid names, and the underlying [`LefDefError`] are kept
/// distinct, with named variants for a refused clobber and a missing
/// technology.
#[derive(Debug)]
pub enum TechnologyStoreError {
    Io(io::Error),
    Lef(LefDefError),
    InvalidName(String),
    /// A technology with this name is already stored; storing is create-only.
    AlreadyExists(String),
    /// No technology is stored under this name.
    NotFound(String),
}

impl std::fmt::Display for TechnologyStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TechnologyStoreError::Io(error) => write!(f, "technology file error: {error}"),
            TechnologyStoreError::Lef(error) => write!(f, "invalid lef library: {error}"),
            TechnologyStoreError::InvalidName(message) => f.write_str(message),
            TechnologyStoreError::AlreadyExists(name) => {
                write!(f, "technology '{name}' already exists")
            }
            TechnologyStoreError::NotFound(name) => {
                write!(f, "unknown technology '{name}'")
            }
        }
    }
}

impl std::error::Error for TechnologyStoreError {}

impl From<io::Error> for TechnologyStoreError {
    fn from(error: io::Error) -> Self {
        TechnologyStoreError::Io(error)
    }
}

impl From<LefDefError> for TechnologyStoreError {
    fn from(error: LefDefError) -> Self {
        TechnologyStoreError::Lef(error)
    }
}

/// Durable store of LEF technologies under a project root.
pub struct TechnologyStore;

impl TechnologyStore {
    /// `<project>/.icstudio/technology`.
    pub fn root(project: &Path) -> PathBuf {
        project.join(STATE_DIRECTORY).join(TECHNOLOGIES_DIRECTORY)
    }

    /// Validated file-name stem of a stored technology.
    fn checked_name(name: &str) -> Result<String, TechnologyStoreError> {
        let checked = ProjectNames::component("technology", name.to_string())
            .map_err(|error| TechnologyStoreError::InvalidName(error.to_string()))?;
        if checked == "." || checked == ".." {
            return Err(TechnologyStoreError::InvalidName(format!(
                "technology name '{checked}' is not a file name"
            )));
        }
        Ok(checked)
    }

    /// Path of the stored technology `name`, validating the name first.
    pub fn path(project: &Path, name: &str) -> Result<PathBuf, TechnologyStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{LEF_EXTENSION}")))
    }

    /// Stores `library` as a new technology `name`; returns the stored path.
    ///
    /// The name is validated and the library is serialized fully (with
    /// [`write_lef`], so the stored bytes are the canonical re-emission)
    /// before anything is written. If a technology with this name already
    /// exists, the save is refused with
    /// `technology '<name>' already exists` and the stored file is left
    /// unchanged. The write itself is atomic-ish like
    /// [`crate::LayoutStore`]: bytes are written (and synced) to a temporary
    /// sibling file, which is then renamed onto the destination.
    pub fn save_new(
        project: &Path,
        name: &str,
        library: &LefLibrary,
    ) -> Result<PathBuf, TechnologyStoreError> {
        let checked = Self::checked_name(name)?;
        // Encoding validates the library before any file is touched.
        let text = write_lef(library)?;
        let destination = Self::path(project, &checked)?;
        if destination.exists() {
            return Err(TechnologyStoreError::AlreadyExists(checked));
        }
        std::fs::create_dir_all(Self::root(project))?;
        let temporary = temporary_sibling(&destination);
        let staged = (|| -> Result<(), TechnologyStoreError> {
            write_synced(&temporary, text.as_bytes())?;
            // Re-check at publish time so a clobber is refused rather than
            // silently renamed over.
            if destination.exists() {
                return Err(TechnologyStoreError::AlreadyExists(checked.clone()));
            }
            replace_atomic(&temporary, &destination)?;
            Ok(())
        })();
        if staged.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        staged?;
        Ok(destination)
    }

    /// Sorted names of the stored technologies; a missing directory is empty.
    ///
    /// Only regular files with the `.lef` suffix count (its suffix stripped);
    /// entries with any other suffix, and directories, are ignored.
    pub fn list(project: &Path) -> Result<Vec<String>, TechnologyStoreError> {
        let entries = match std::fs::read_dir(Self::root(project)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue;
            }
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some(LEF_EXTENSION) {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
                names.push(stem.to_string());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Reads and parses the stored technology `name`.
    ///
    /// A name with nothing stored under it is the named error
    /// `unknown technology '<name>'`.
    pub fn open(project: &Path, name: &str) -> Result<LefLibrary, TechnologyStoreError> {
        let checked = Self::checked_name(name)?;
        let destination = Self::path(project, &checked)?;
        let text = match std::fs::read_to_string(&destination) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(TechnologyStoreError::NotFound(checked));
            }
            Err(error) => return Err(error.into()),
        };
        Ok(parse_lef(&text)?)
    }
}

/// Unique sibling temporary path for an atomic-ish write.
fn temporary_sibling(destination: &Path) -> PathBuf {
    let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("technology");
    destination.with_file_name(format!(
        ".{file_name}.tmp.{}.{}",
        std::process::id(),
        sequence
    ))
}

/// Writes and fsyncs one staged file.
fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), TechnologyStoreError> {
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(label: &str) -> PathBuf {
        static TEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = TEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "icstudio-tech-store-{label}-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// A parsed LEF library with layers, a via, and macros, at a
    /// non-default DBU so the round trip proves the units were kept.
    fn sample() -> (LefLibrary, String) {
        let text = "\
VERSION 5.8 ;
UNITS
  DATABASE MICRONS 2000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal1
LAYER via1
  TYPE CUT ;
END via1
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
MACRO INVX1
  CLASS CORE ;
  SIZE 1.0 BY 2.0 ;
END INVX1
END LIBRARY
";
        (parse_lef(text).expect("parse sample LEF"), text.to_string())
    }

    #[test]
    fn save_new_list_and_open_round_trip_canonical_bytes() {
        let root = temporary("round-trip");
        assert_eq!(TechnologyStore::list(&root).unwrap(), Vec::<String>::new());
        let (library, original_text) = sample();

        let stored = TechnologyStore::save_new(&root, "beta", &library).unwrap();
        assert_eq!(stored, TechnologyStore::path(&root, "beta").unwrap());
        assert_eq!(
            stored,
            root.join(".icstudio").join("technology").join("beta.lef")
        );
        TechnologyStore::save_new(&root, "alpha", &library).unwrap();
        assert_eq!(TechnologyStore::list(&root).unwrap(), ["alpha", "beta"]);

        // Stored bytes are the canonical re-emission, not the original text,
        // and they re-parse to exactly the stored library.
        let canonical = write_lef(&library).unwrap();
        assert_ne!(canonical, original_text);
        assert_eq!(std::fs::read_to_string(&stored).unwrap(), canonical);
        assert_eq!(parse_lef(&canonical).unwrap(), library);
        assert_eq!(TechnologyStore::open(&root, "beta").unwrap(), library);
        assert_eq!(TechnologyStore::open(&root, "alpha").unwrap(), library);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_new_refuses_to_clobber_and_leaves_the_file_unchanged() {
        let root = temporary("clobber");
        let (library, _) = sample();
        TechnologyStore::save_new(&root, "tech1", &library).unwrap();
        let destination = TechnologyStore::path(&root, "tech1").unwrap();
        let before = std::fs::read(&destination).unwrap();

        // A different library under the same name must be refused.
        let mut other = library.clone();
        other.dbu_per_micron = 1000;
        let error = TechnologyStore::save_new(&root, "tech1", &other).unwrap_err();
        assert_eq!(error.to_string(), "technology 'tech1' already exists");
        assert_eq!(std::fs::read(&destination).unwrap(), before);
        assert_eq!(TechnologyStore::open(&root, "tech1").unwrap(), library);
        assert_eq!(TechnologyStore::list(&root).unwrap(), ["tech1"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn names_must_be_single_safe_components() {
        let root = Path::new("/tmp/project");
        for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
            assert!(
                TechnologyStore::path(root, name).is_err(),
                "name '{name}' must be rejected"
            );
        }
        let too_long = "a".repeat(129);
        assert!(TechnologyStore::path(root, &too_long).is_err());
        assert!(TechnologyStore::path(root, "tech-1_v2").is_ok());
        assert_eq!(
            TechnologyStore::path(root, "tech1").unwrap(),
            Path::new("/tmp/project/.icstudio/technology/tech1.lef")
        );

        // A rejected name stores nothing (not even the directory).
        let directory = temporary("invalid-name");
        let (library, _) = sample();
        for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
            assert!(TechnologyStore::save_new(&directory, name, &library).is_err());
            assert!(TechnologyStore::open(&directory, name).is_err());
        }
        assert!(!TechnologyStore::root(&directory).exists());
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn open_of_a_missing_technology_is_a_named_error() {
        let root = temporary("missing");
        let error = TechnologyStore::open(&root, "missing").unwrap_err();
        assert_eq!(error.to_string(), "unknown technology 'missing'");
        // Also when the technology directory does not exist yet.
        let fresh = temporary("missing-fresh");
        let error = TechnologyStore::open(&fresh, "missing").unwrap_err();
        assert_eq!(error.to_string(), "unknown technology 'missing'");
        std::fs::remove_dir_all(root).unwrap();
        std::fs::remove_dir_all(fresh).unwrap();
    }

    #[test]
    fn list_ignores_non_lef_entries() {
        let root = temporary("list");
        let (library, _) = sample();
        TechnologyStore::save_new(&root, "beta", &library).unwrap();
        TechnologyStore::save_new(&root, "alpha", &library).unwrap();
        let directory = TechnologyStore::root(&root);
        std::fs::write(directory.join("notes.txt"), "not a technology").unwrap();
        std::fs::write(directory.join("alpha.gds"), "not a technology").unwrap();
        std::fs::write(directory.join("no-extension"), "not a technology").unwrap();
        std::fs::create_dir_all(directory.join("subdir.lef")).unwrap();
        assert_eq!(TechnologyStore::list(&root).unwrap(), ["alpha", "beta"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_library_that_cannot_be_serialized_stores_nothing() {
        let root = temporary("unserializable");
        let (mut library, _) = sample();
        library.dbu_per_micron = 0;
        let error = TechnologyStore::save_new(&root, "tech1", &library).unwrap_err();
        assert!(error.to_string().contains("dbu_per_micron"), "{error}");
        assert!(!TechnologyStore::path(&root, "tech1").unwrap().exists());
        assert!(!TechnologyStore::root(&root).exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_corrupt_stored_file_is_rejected_on_open() {
        let root = temporary("corrupt");
        std::fs::create_dir_all(TechnologyStore::root(&root)).unwrap();
        std::fs::write(
            TechnologyStore::root(&root).join("broken.lef"),
            "LAYER metal1\n  TYPE ROUTING ;\n",
        )
        .unwrap();
        let error = TechnologyStore::open(&root, "broken").unwrap_err();
        assert!(error.to_string().contains("unterminated"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }
}
