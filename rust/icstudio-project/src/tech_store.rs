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
//! Every technology also has a revision sidecar `<name>.rev` holding one
//! unsigned 64-bit decimal integer with no trailing newline (the layout
//! sidecar convention in [`crate::LayoutStore`]). A technology created by
//! [`TechnologyStore::save_new`] is at revision 1; a `.lef` without a
//! sidecar (written before revisioning) also reads as revision 1. That
//! differs from layouts, whose missing sidecar reads as revision 0, because
//! a layout's first checked save expects revision 0 whereas a technology is
//! created at revision 1. [`TechnologyStore::save_at`] replaces the library
//! (and bumps the sidecar to `expected_revision + 1`) only when the stored
//! revision equals the caller's expected revision, so expected revision 0
//! is never valid for an update: it conflicts against the current revision
//! (which is always >= 1 for a stored technology). [`TechnologyStore::open`]
//! still returns just the library; [`TechnologyStore::open_with_revision`]
//! returns it together with its revision, mirroring
//! [`crate::LayoutStore::open`].
//!
//! Bounds: this is storage only. Nothing attaches a stored technology to
//! any library or cell yet. There is no journal for technologies in this
//! slice: publishing renames the `.lef` file first and the `.rev` sidecar
//! second (both staged and synced beforehand), so a crash between the two
//! renames can leave the pair inconsistent -- the new library with the old
//! revision (or, for a new technology, with a missing or stale sidecar).
//! Layouts avoid that window with a write-ahead journal; technologies do
//! not yet.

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
/// File extension of a stored technology revision sidecar.
pub const REVISION_EXTENSION: &str = "rev";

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
    /// The caller's expected revision does not match the stored one.
    RevisionConflict {
        expected: u64,
        current: u64,
    },
    /// The revision sidecar is unreadable as an unsigned 64-bit integer.
    InvalidRevision(String),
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
            TechnologyStoreError::RevisionConflict { expected, current } => {
                write!(
                    f,
                    "revision conflict: expected {expected}, current {current}"
                )
            }
            TechnologyStoreError::InvalidRevision(message) => f.write_str(message),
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

    /// Path of the revision sidecar of the stored technology `name`.
    pub fn revision_path(project: &Path, name: &str) -> Result<PathBuf, TechnologyStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{REVISION_EXTENSION}")))
    }

    /// Reads a revision sidecar; a missing sidecar is revision 1.
    ///
    /// Technologies are created at revision 1 by
    /// [`TechnologyStore::save_new`], so a `.lef` written before revisions
    /// existed (no sidecar) reads as revision 1, unlike layouts whose
    /// missing sidecar reads as revision 0.
    fn stored_revision(sidecar: &Path) -> Result<u64, TechnologyStoreError> {
        match std::fs::read_to_string(sidecar) {
            Ok(text) => text.trim().parse::<u64>().map_err(|_| {
                TechnologyStoreError::InvalidRevision(format!(
                    "technology revision file '{}' is not an unsigned 64-bit integer: {:?}",
                    sidecar.display(),
                    text
                ))
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(1),
            Err(error) => Err(error.into()),
        }
    }

    /// Current revision of a stored technology (`1` when no sidecar exists).
    ///
    /// Like [`crate::LayoutStore::revision`], this reads only the sidecar: a
    /// missing sidecar reads as 1 whether or not a `.lef` is stored under
    /// the name. Use `open`, `open_with_revision`, or `save_at` when the
    /// named `unknown technology '<name>'` error is required for a missing
    /// name.
    pub fn revision(project: &Path, name: &str) -> Result<u64, TechnologyStoreError> {
        Self::stored_revision(&Self::revision_path(project, name)?)
    }

    /// Stores `library` as a new technology `name` at revision 1; returns
    /// the stored path.
    ///
    /// The name is validated and the library is serialized fully (with
    /// [`write_lef`], so the stored bytes are the canonical re-emission)
    /// before anything is written. If a technology with this name already
    /// exists, the save is refused with
    /// `technology '<name>' already exists` and the stored files are left
    /// unchanged. The `.lef` and its `<name>.rev` sidecar (revision 1) are
    /// each written (and synced) to a temporary sibling file, then renamed
    /// onto their destinations, `.lef` first and `.rev` second, like
    /// [`crate::LayoutStore`]. There is no journal: a crash between the two
    /// renames can leave the pair inconsistent (see the module docs).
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
        let sidecar = Self::revision_path(project, &checked)?;
        publish_pair(&destination, &sidecar, text.as_bytes(), 1, || {
            // Re-check at publish time so a clobber is refused rather than
            // silently renamed over.
            if destination.exists() {
                return Err(TechnologyStoreError::AlreadyExists(checked.clone()));
            }
            Ok(())
        })?;
        Ok(destination)
    }

    /// Replaces the stored technology `name` when its revision equals
    /// `expected_revision`; returns the new revision (`expected_revision + 1`).
    ///
    /// An unknown technology is the named error
    /// `unknown technology '<name>'`. The library is serialized fully (with
    /// [`write_lef`]) before anything is written, and a stale expectation
    /// is rejected with `revision conflict: expected N, current M` before
    /// anything is written, leaving both files unchanged. Expected revision
    /// 0 is never valid here -- a stored technology is at revision >= 1, so
    /// 0 reports as a conflict. On success the `.lef` is renamed first and
    /// the `.rev` sidecar second (both staged and synced beforehand; see
    /// the module docs for the crash window -- there is no journal).
    pub fn save_at(
        project: &Path,
        name: &str,
        expected_revision: u64,
        library: &LefLibrary,
    ) -> Result<u64, TechnologyStoreError> {
        let checked = Self::checked_name(name)?;
        let destination = Self::path(project, &checked)?;
        if !destination.exists() {
            return Err(TechnologyStoreError::NotFound(checked));
        }
        // Encoding validates the library before the revision check and
        // before any file is touched.
        let text = write_lef(library)?;
        let sidecar = Self::revision_path(project, &checked)?;
        let current = Self::stored_revision(&sidecar)?;
        if current != expected_revision {
            return Err(TechnologyStoreError::RevisionConflict {
                expected: expected_revision,
                current,
            });
        }
        let next = expected_revision.checked_add(1).ok_or_else(|| {
            TechnologyStoreError::InvalidRevision("technology revision overflow".to_string())
        })?;
        publish_pair(&destination, &sidecar, text.as_bytes(), next, || Ok(()))?;
        Ok(next)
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

    /// Reads and parses the stored technology `name` together with its
    /// stored revision, mirroring [`crate::LayoutStore::open`].
    ///
    /// A name with nothing stored under it is the named error
    /// `unknown technology '<name>'`, as for [`TechnologyStore::open`].
    pub fn open_with_revision(
        project: &Path,
        name: &str,
    ) -> Result<(LefLibrary, u64), TechnologyStoreError> {
        let library = Self::open(project, name)?;
        let revision = Self::revision(project, name)?;
        Ok((library, revision))
    }
}

/// Stages the `.lef`/`.rev` pair, syncs both, then renames `.lef` first
/// and `.rev` second. `before_publish` runs after staging and before any
/// rename. The sidecar holds the plain decimal revision with no trailing
/// newline, mirroring [`crate::LayoutStore`]. On error any staged
/// temporaries are removed; an interruption between the two renames can
/// still leave the pair inconsistent (see the module docs: no journal).
fn publish_pair(
    destination: &Path,
    sidecar: &Path,
    bytes: &[u8],
    revision: u64,
    before_publish: impl FnOnce() -> Result<(), TechnologyStoreError>,
) -> Result<(), TechnologyStoreError> {
    let lef_temporary = temporary_sibling(destination);
    let rev_temporary = temporary_sibling(sidecar);
    let staged = (|| -> Result<(), TechnologyStoreError> {
        write_synced(&lef_temporary, bytes)?;
        write_synced(&rev_temporary, revision.to_string().as_bytes())?;
        before_publish()?;
        replace_atomic(&lef_temporary, destination)?;
        replace_atomic(&rev_temporary, sidecar)?;
        Ok(())
    })();
    if staged.is_err() {
        let _ = std::fs::remove_file(&lef_temporary);
        let _ = std::fs::remove_file(&rev_temporary);
    }
    staged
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
        let sidecar = TechnologyStore::revision_path(&root, "tech1").unwrap();
        let rev_before = std::fs::read(&sidecar).unwrap();

        // A different library under the same name must be refused.
        let mut other = library.clone();
        other.dbu_per_micron = 1000;
        let error = TechnologyStore::save_new(&root, "tech1", &other).unwrap_err();
        assert_eq!(error.to_string(), "technology 'tech1' already exists");
        assert_eq!(std::fs::read(&destination).unwrap(), before);
        assert_eq!(std::fs::read(&sidecar).unwrap(), rev_before);
        assert_eq!(TechnologyStore::revision(&root, "tech1").unwrap(), 1);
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

    #[test]
    fn save_new_writes_a_revision_one_sidecar() {
        let root = temporary("rev-one");
        let (library, _) = sample();
        TechnologyStore::save_new(&root, "tech1", &library).unwrap();
        let sidecar = TechnologyStore::revision_path(&root, "tech1").unwrap();
        assert_eq!(
            sidecar,
            root.join(".icstudio").join("technology").join("tech1.rev")
        );
        // The layout sidecar convention: plain decimal, no trailing newline.
        assert_eq!(std::fs::read(&sidecar).unwrap(), b"1");
        assert_eq!(TechnologyStore::revision(&root, "tech1").unwrap(), 1);
        assert_eq!(
            TechnologyStore::open_with_revision(&root, "tech1").unwrap(),
            (library, 1)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_at_bumps_the_revision_and_stores_canonical_bytes() {
        let root = temporary("save-at");
        let (library, _) = sample();
        TechnologyStore::save_new(&root, "tech1", &library).unwrap();
        let mut updated = library.clone();
        updated.dbu_per_micron = 1000;
        assert_eq!(
            TechnologyStore::save_at(&root, "tech1", 1, &updated).unwrap(),
            2
        );
        assert_eq!(TechnologyStore::revision(&root, "tech1").unwrap(), 2);
        assert_eq!(
            std::fs::read(TechnologyStore::revision_path(&root, "tech1").unwrap()).unwrap(),
            b"2"
        );
        let destination = TechnologyStore::path(&root, "tech1").unwrap();
        assert_eq!(
            std::fs::read_to_string(&destination).unwrap(),
            write_lef(&updated).unwrap()
        );
        assert_eq!(TechnologyStore::open(&root, "tech1").unwrap(), updated);
        assert_eq!(
            TechnologyStore::open_with_revision(&root, "tech1").unwrap(),
            (updated, 2)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_at_conflict_leaves_both_files_unchanged() {
        let root = temporary("conflict");
        let (library, _) = sample();
        TechnologyStore::save_new(&root, "tech1", &library).unwrap();
        let mut updated = library.clone();
        updated.dbu_per_micron = 1000;
        TechnologyStore::save_at(&root, "tech1", 1, &updated).unwrap();
        let lef_before = std::fs::read(TechnologyStore::path(&root, "tech1").unwrap()).unwrap();
        let rev_before =
            std::fs::read(TechnologyStore::revision_path(&root, "tech1").unwrap()).unwrap();

        // A stale expectation, and expected 0 which is never valid for an
        // update of a stored technology, conflict by the same wording.
        for expected in [1, 0] {
            let error = TechnologyStore::save_at(&root, "tech1", expected, &library).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!("revision conflict: expected {expected}, current 2")
            );
            assert_eq!(
                std::fs::read(TechnologyStore::path(&root, "tech1").unwrap()).unwrap(),
                lef_before
            );
            assert_eq!(
                std::fs::read(TechnologyStore::revision_path(&root, "tech1").unwrap()).unwrap(),
                rev_before
            );
        }
        assert_eq!(TechnologyStore::open(&root, "tech1").unwrap(), updated);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn save_at_an_unknown_technology_is_a_named_error() {
        let root = temporary("save-at-missing");
        let (library, _) = sample();
        let error = TechnologyStore::save_at(&root, "missing", 1, &library).unwrap_err();
        assert_eq!(error.to_string(), "unknown technology 'missing'");
        // Existence is checked before the revision check, so even expected
        // 0 on an unknown name is NotFound rather than a conflict.
        let error = TechnologyStore::save_at(&root, "missing", 0, &library).unwrap_err();
        assert_eq!(error.to_string(), "unknown technology 'missing'");
        assert!(!TechnologyStore::root(&root).exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_missing_sidecar_reads_as_revision_one_and_can_be_updated() {
        let root = temporary("missing-sidecar");
        let (library, _) = sample();
        TechnologyStore::save_new(&root, "tech1", &library).unwrap();
        std::fs::remove_file(TechnologyStore::revision_path(&root, "tech1").unwrap()).unwrap();
        // Technologies are created at revision 1, so a pre-revisioning
        // `.lef` without a sidecar reads as 1 (layouts read 0 instead).
        assert_eq!(TechnologyStore::revision(&root, "tech1").unwrap(), 1);
        let mut updated = library.clone();
        updated.dbu_per_micron = 1000;
        assert_eq!(
            TechnologyStore::save_at(&root, "tech1", 1, &updated).unwrap(),
            2
        );
        assert_eq!(
            std::fs::read(TechnologyStore::revision_path(&root, "tech1").unwrap()).unwrap(),
            b"2"
        );
        assert_eq!(TechnologyStore::open(&root, "tech1").unwrap(), updated);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_corrupt_sidecar_is_a_named_error() {
        let root = temporary("corrupt-sidecar");
        let (library, _) = sample();
        TechnologyStore::save_new(&root, "tech1", &library).unwrap();
        std::fs::write(
            TechnologyStore::revision_path(&root, "tech1").unwrap(),
            b"not-a-number",
        )
        .unwrap();
        let error = TechnologyStore::revision(&root, "tech1").unwrap_err();
        assert!(
            error.to_string().contains("technology revision file"),
            "{error}"
        );
        assert!(error.to_string().contains("unsigned 64-bit"), "{error}");
        let error = TechnologyStore::save_at(&root, "tech1", 1, &library).unwrap_err();
        assert!(error.to_string().contains("unsigned 64-bit"), "{error}");
        let error = TechnologyStore::open_with_revision(&root, "tech1").unwrap_err();
        assert!(error.to_string().contains("unsigned 64-bit"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn list_ignores_revision_sidecars() {
        let root = temporary("list-rev");
        let (library, _) = sample();
        TechnologyStore::save_new(&root, "beta", &library).unwrap();
        TechnologyStore::save_new(&root, "alpha", &library).unwrap();
        // `save_new`'s sidecars are already in the directory; neither the
        // stored sidecars nor a stray orphan emit a listing entry.
        assert!(
            TechnologyStore::revision_path(&root, "alpha")
                .unwrap()
                .exists()
        );
        std::fs::write(TechnologyStore::root(&root).join("orphan.rev"), "7").unwrap();
        assert_eq!(TechnologyStore::list(&root).unwrap(), ["alpha", "beta"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
