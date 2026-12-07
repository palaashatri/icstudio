//! Durable schematic store rooted at a project directory.
//!
//! Schematics live at `<root>/.icstudio/schematics/<name>.icsch`. Saves are
//! revision-checked and atomic (temporary file, fsync, rename).

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::SchematicError;
use crate::codec::SchematicCodec;
use crate::ir::{Schematic, validate_name};

/// Project-directory store for durable schematics.
pub struct SchematicStore;

const EXTENSION: &str = "icsch";
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

impl SchematicStore {
    fn directory(root: &Path) -> PathBuf {
        root.join(".icstudio").join("schematics")
    }

    fn path(root: &Path, name: &str) -> Result<PathBuf, SchematicError> {
        validate_store_name(name)?;
        Ok(Self::directory(root).join(format!("{name}.{EXTENSION}")))
    }

    /// Reads and decodes one stored schematic.
    pub fn open(root: &Path, name: &str) -> Result<Schematic, SchematicError> {
        let path = Self::path(root, name)?;
        let text = fs::read_to_string(&path)
            .map_err(|error| SchematicError(format!("cannot read schematic '{name}': {error}")))?;
        let schematic = SchematicCodec::deserialize(&text)?;
        if schematic.name() != name {
            return Err(SchematicError(format!(
                "schematic file for '{name}' contains '{}'",
                schematic.name()
            )));
        }
        Ok(schematic)
    }

    /// Saves a schematic when its stored revision equals `expected_revision`.
    ///
    /// On success the schematic is stored at `expected_revision + 1` and the
    /// saved value is returned. A stale expectation is rejected with
    /// `revision conflict: expected N, current M`.
    pub fn save(
        root: &Path,
        expected_revision: u64,
        schematic: &Schematic,
    ) -> Result<Schematic, SchematicError> {
        let name = schematic.name();
        let path = Self::path(root, name)?;
        let current_revision = match fs::read_to_string(&path) {
            Ok(text) => SchematicCodec::deserialize(&text)?.revision(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => {
                return Err(SchematicError(format!(
                    "cannot read schematic '{name}': {error}"
                )));
            }
        };
        if current_revision != expected_revision {
            return Err(SchematicError(format!(
                "revision conflict: expected {expected_revision}, current {current_revision}"
            )));
        }
        let saved = schematic.clone().with_revision(expected_revision + 1);
        let text = SchematicCodec::serialize(&saved)?;
        let directory = Self::directory(root);
        fs::create_dir_all(&directory).map_err(|error| {
            SchematicError(format!("cannot create schematic directory: {error}"))
        })?;
        let temporary = directory.join(format!(
            ".{name}.{EXTENSION}.tmp.{}.{}",
            std::process::id(),
            TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        let write = || -> std::io::Result<()> {
            let mut file = fs::File::create(&temporary)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(&temporary, &path)
        };
        if let Err(error) = write() {
            let _ = fs::remove_file(&temporary);
            return Err(SchematicError(format!(
                "cannot write schematic '{name}': {error}"
            )));
        }
        Ok(saved)
    }

    /// Lists stored schematic names in sorted order.
    pub fn list(root: &Path) -> Result<Vec<String>, SchematicError> {
        let directory = Self::directory(root);
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(SchematicError(format!(
                    "cannot list schematics in '{}': {error}",
                    directory.display()
                )));
            }
        };
        let suffix = format!(".{EXTENSION}");
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry
                .map_err(|error| SchematicError(format!("cannot list schematics: {error}")))?;
            if !entry
                .file_type()
                .map_err(|error| SchematicError(format!("cannot list schematics: {error}")))?
                .is_file()
            {
                continue;
            }
            let file_name = entry.file_name();
            let Some(file_name) = file_name.to_str() else {
                continue;
            };
            if let Some(stem) = file_name.strip_suffix(&suffix) {
                names.push(stem.to_string());
            }
        }
        names.sort();
        Ok(names)
    }
}

/// The schematic naming rules plus file-name safety (no path separators).
fn validate_store_name(name: &str) -> Result<(), SchematicError> {
    validate_name("schematic", name)?;
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(SchematicError(format!(
            "schematic name '{name}' is not a safe file name"
        )));
    }
    Ok(())
}
