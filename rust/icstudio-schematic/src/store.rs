//! Durable schematic store rooted at a project directory.
//!
//! Schematics live at `<root>/.icstudio/schematics/<name>.icsch`. Saves are
//! revision-checked, serialized by a per-schematic lock file, and atomic
//! (temporary file, fsync, rename), so two concurrent writers can never both
//! commit from the same base revision. A stale writer receives a
//! [`SchematicConflict`] carrying the semantic [`SchematicDiff`] between the
//! stored schematic and its rejected proposal.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::SchematicError;
use crate::codec::SchematicCodec;
use crate::diff::SchematicDiff;
use crate::ir::{Schematic, validate_name};

/// Project-directory store for durable schematics.
pub struct SchematicStore;

const EXTENSION: &str = "icsch";
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// A stale-writer conflict: the stored revision differs from the expected one.
///
/// `diff` is the semantic difference from the currently stored schematic to
/// the rejected proposal (or from an empty schematic when nothing is stored),
/// so the writer can see exactly what changed in the meantime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchematicConflict {
    expected: u64,
    current: u64,
    diff: Box<SchematicDiff>,
}

impl SchematicConflict {
    /// Revision the writer based its change on.
    pub fn expected(&self) -> u64 {
        self.expected
    }

    /// Revision currently stored.
    pub fn current(&self) -> u64 {
        self.current
    }

    /// Semantic diff from the stored schematic to the rejected proposal.
    pub fn diff(&self) -> &SchematicDiff {
        self.diff.as_ref()
    }

    /// The stable conflict message (`revision conflict: expected N, current M`).
    pub fn message(&self) -> String {
        format!(
            "revision conflict: expected {}, current {}",
            self.expected, self.current
        )
    }
}

impl std::fmt::Display for SchematicConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

/// Failure of [`SchematicStore::save_with_report`].
#[derive(Debug)]
pub enum SchematicSaveError {
    /// The expected revision was stale; carries the semantic diff.
    Conflict(SchematicConflict),
    /// Any other storage, codec, or validation failure.
    Message(SchematicError),
}

impl SchematicSaveError {
    /// Human-readable message; the conflict prefix is unchanged.
    pub fn message(&self) -> String {
        match self {
            SchematicSaveError::Conflict(conflict) => conflict.message(),
            SchematicSaveError::Message(error) => error.0.clone(),
        }
    }

    /// The semantic diff when this is a revision conflict.
    pub fn diff(&self) -> Option<&SchematicDiff> {
        match self {
            SchematicSaveError::Conflict(conflict) => Some(conflict.diff()),
            SchematicSaveError::Message(_) => None,
        }
    }
}

impl std::fmt::Display for SchematicSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for SchematicSaveError {}

impl From<SchematicSaveError> for SchematicError {
    fn from(error: SchematicSaveError) -> Self {
        match error {
            SchematicSaveError::Conflict(conflict) => SchematicError(conflict.message()),
            SchematicSaveError::Message(error) => error,
        }
    }
}

impl From<SchematicError> for SchematicSaveError {
    fn from(error: SchematicError) -> Self {
        SchematicSaveError::Message(error)
    }
}

impl SchematicStore {
    fn directory(root: &Path) -> PathBuf {
        root.join(".icstudio").join("schematics")
    }

    fn path(root: &Path, name: &str) -> Result<PathBuf, SchematicError> {
        validate_store_name(name)?;
        Ok(Self::directory(root).join(format!("{name}.{EXTENSION}")))
    }

    fn lock_path(root: &Path, name: &str) -> Result<PathBuf, SchematicError> {
        validate_store_name(name)?;
        Ok(Self::directory(root).join(format!(".{name}.{EXTENSION}.lock")))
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
        Self::save_with_report(root, expected_revision, schematic).map_err(SchematicError::from)
    }

    /// Like [`SchematicStore::save`], but a stale revision returns the
    /// [`SchematicConflict`] with its semantic diff instead of a plain message.
    ///
    /// The revision check and the write run under an exclusive per-schematic
    /// lock, so of two concurrent writers starting from the same revision
    /// exactly one commits and the other observes the winner's revision.
    pub fn save_with_report(
        root: &Path,
        expected_revision: u64,
        schematic: &Schematic,
    ) -> Result<Schematic, SchematicSaveError> {
        let name = schematic.name();
        let path = Self::path(root, name)?;
        let directory = Self::directory(root);
        fs::create_dir_all(&directory).map_err(|error| {
            SchematicError(format!("cannot create schematic directory: {error}"))
        })?;
        let _lock = FileLock::acquire(Self::lock_path(root, name)?)
            .map_err(|error| SchematicError(format!("cannot lock schematic '{name}': {error}")))?;

        let current = match fs::read_to_string(&path) {
            Ok(text) => Some(SchematicCodec::deserialize(&text)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(SchematicSaveError::Message(SchematicError(format!(
                    "cannot read schematic '{name}': {error}"
                ))));
            }
        };
        let current_revision = current.as_ref().map(Schematic::revision).unwrap_or(0);
        if current_revision != expected_revision {
            let base = match current {
                Some(current) => current,
                None => Schematic::new(name)?,
            };
            return Err(SchematicSaveError::Conflict(SchematicConflict {
                expected: expected_revision,
                current: current_revision,
                diff: Box::new(SchematicDiff::between(&base, schematic)),
            }));
        }

        let saved = schematic.clone().with_revision(expected_revision + 1);
        let text = SchematicCodec::serialize(&saved)?;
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
            return Err(SchematicSaveError::Message(SchematicError(format!(
                "cannot write schematic '{name}': {error}"
            ))));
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

/// Cross-process exclusive lock built from an atomically created lock file.
///
/// `std` exposes no portable file locking and the crates forbid `unsafe`, so
/// the lock is a `create_new` sentinel: whoever creates it owns the critical
/// section and removes it on drop.
struct FileLock {
    path: PathBuf,
}

const LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(1);

impl FileLock {
    fn acquire(path: PathBuf) -> std::io::Result<Self> {
        let deadline = std::time::Instant::now() + LOCK_TIMEOUT;
        loop {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(_) => return Ok(FileLock { path }),
                Err(error) if lock_is_contended(&error) => {
                    if std::time::Instant::now() >= deadline {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::WouldBlock,
                            format!(
                                "timed out waiting for lock {} (last error: {error})",
                                path.display()
                            ),
                        ));
                    }
                    std::thread::sleep(LOCK_POLL);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

/// Whether a failed `create_new` on the lock file means another writer holds,
/// or is just releasing, the lock.
///
/// On Windows a lock file its owner has just removed can stay in a
/// delete-pending state while another handle (an antivirus scanner, for one)
/// is still open on it; creating it again then fails with `ERROR_ACCESS_DENIED`
/// instead of `ERROR_FILE_EXISTS`, so that is contention too. A real
/// permission problem still surfaces, as the timeout's `last error`.
fn lock_is_contended(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::AlreadyExists
        || (cfg!(windows) && error.kind() == std::io::ErrorKind::PermissionDenied)
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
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

#[cfg(test)]
mod tests {
    use super::lock_is_contended;
    use std::io::{Error, ErrorKind};

    #[test]
    fn an_existing_lock_file_is_contention_everywhere() {
        assert!(lock_is_contended(&Error::from(ErrorKind::AlreadyExists)));
    }

    #[test]
    fn access_denied_is_contention_only_on_windows() {
        // Windows reports a delete-pending lock file as access denied.
        assert_eq!(
            lock_is_contended(&Error::from(ErrorKind::PermissionDenied)),
            cfg!(windows)
        );
    }

    #[test]
    fn other_errors_are_not_contention() {
        assert!(!lock_is_contended(&Error::from(ErrorKind::NotFound)));
    }
}
