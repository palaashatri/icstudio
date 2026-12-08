//! Durable symbol store rooted at a project directory.
//!
//! Symbols live at `<root>/.icstudio/symbols/<name>.icsym`. Saves are
//! revision-checked, serialized by a per-symbol lock file, and atomic
//! (temporary file, fsync, rename), so two concurrent writers can never both
//! commit from the same base revision. A stale writer receives a
//! [`SymbolConflict`] carrying the expected and current revisions.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::codec::SymbolCodec;
use super::ir::{Symbol, SymbolError};
use crate::ir::validate_name;

/// Project-directory store for durable symbols.
pub struct SymbolStore;

const EXTENSION: &str = "icsym";
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// A stale-writer conflict: the stored revision differs from the expected one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolConflict {
    expected: u64,
    current: u64,
}

impl SymbolConflict {
    /// Revision the writer based its change on.
    pub fn expected(&self) -> u64 {
        self.expected
    }

    /// Revision currently stored.
    pub fn current(&self) -> u64 {
        self.current
    }

    /// The stable conflict message (`revision conflict: expected N, current M`).
    pub fn message(&self) -> String {
        format!(
            "revision conflict: expected {}, current {}",
            self.expected, self.current
        )
    }
}

impl std::fmt::Display for SymbolConflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

/// Failure of [`SymbolStore::save_with_report`].
#[derive(Debug)]
pub enum SymbolSaveError {
    /// The expected revision was stale.
    Conflict(SymbolConflict),
    /// Any other storage, codec, or validation failure.
    Message(SymbolError),
}

impl SymbolSaveError {
    /// Human-readable message; the conflict prefix is unchanged.
    pub fn message(&self) -> String {
        match self {
            SymbolSaveError::Conflict(conflict) => conflict.message(),
            SymbolSaveError::Message(error) => error.0.clone(),
        }
    }
}

impl std::fmt::Display for SymbolSaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for SymbolSaveError {}

impl From<SymbolSaveError> for SymbolError {
    fn from(error: SymbolSaveError) -> Self {
        match error {
            SymbolSaveError::Conflict(conflict) => SymbolError(conflict.message()),
            SymbolSaveError::Message(error) => error,
        }
    }
}

impl From<SymbolError> for SymbolSaveError {
    fn from(error: SymbolError) -> Self {
        SymbolSaveError::Message(error)
    }
}

impl SymbolStore {
    fn directory(root: &Path) -> PathBuf {
        root.join(".icstudio").join("symbols")
    }

    fn path(root: &Path, name: &str) -> Result<PathBuf, SymbolError> {
        validate_store_name(name)?;
        Ok(Self::directory(root).join(format!("{name}.{EXTENSION}")))
    }

    fn lock_path(root: &Path, name: &str) -> Result<PathBuf, SymbolError> {
        validate_store_name(name)?;
        Ok(Self::directory(root).join(format!(".{name}.{EXTENSION}.lock")))
    }

    /// Reads and decodes one stored symbol.
    pub fn open(root: &Path, name: &str) -> Result<Symbol, SymbolError> {
        let path = Self::path(root, name)?;
        let text = fs::read_to_string(&path)
            .map_err(|error| SymbolError(format!("cannot read symbol '{name}': {error}")))?;
        let symbol = SymbolCodec::deserialize(&text)?;
        if symbol.name() != name {
            return Err(SymbolError(format!(
                "symbol file for '{name}' contains '{}'",
                symbol.name()
            )));
        }
        Ok(symbol)
    }

    /// Saves a symbol when its stored revision equals `expected_revision`.
    ///
    /// On success the symbol is stored at `expected_revision + 1` and the
    /// saved value is returned. A stale expectation is rejected with
    /// `revision conflict: expected N, current M`.
    pub fn save(
        root: &Path,
        expected_revision: u64,
        symbol: &Symbol,
    ) -> Result<Symbol, SymbolError> {
        Self::save_with_report(root, expected_revision, symbol).map_err(SymbolError::from)
    }

    /// Like [`SymbolStore::save`], but a stale revision returns the
    /// [`SymbolConflict`] instead of a plain message.
    ///
    /// The revision check and the write run under an exclusive per-symbol
    /// lock, so of two concurrent writers starting from the same revision
    /// exactly one commits and the other observes the winner's revision.
    pub fn save_with_report(
        root: &Path,
        expected_revision: u64,
        symbol: &Symbol,
    ) -> Result<Symbol, SymbolSaveError> {
        let name = symbol.name();
        let path = Self::path(root, name)?;
        let directory = Self::directory(root);
        fs::create_dir_all(&directory)
            .map_err(|error| SymbolError(format!("cannot create symbol directory: {error}")))?;
        let _lock = FileLock::acquire(Self::lock_path(root, name)?)
            .map_err(|error| SymbolError(format!("cannot lock symbol '{name}': {error}")))?;

        let current = match fs::read_to_string(&path) {
            Ok(text) => Some(SymbolCodec::deserialize(&text)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(SymbolSaveError::Message(SymbolError(format!(
                    "cannot read symbol '{name}': {error}"
                ))));
            }
        };
        let current_revision = current.as_ref().map(Symbol::revision).unwrap_or(0);
        if current_revision != expected_revision {
            return Err(SymbolSaveError::Conflict(SymbolConflict {
                expected: expected_revision,
                current: current_revision,
            }));
        }

        let saved = symbol.clone().with_revision(expected_revision + 1);
        let text = SymbolCodec::serialize(&saved)?;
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
            return Err(SymbolSaveError::Message(SymbolError(format!(
                "cannot write symbol '{name}': {error}"
            ))));
        }
        Ok(saved)
    }

    /// Lists stored symbol names in sorted order.
    pub fn list(root: &Path) -> Result<Vec<String>, SymbolError> {
        let directory = Self::directory(root);
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(SymbolError(format!(
                    "cannot list symbols in '{}': {error}",
                    directory.display()
                )));
            }
        };
        let suffix = format!(".{EXTENSION}");
        let mut names = Vec::new();
        for entry in entries {
            let entry =
                entry.map_err(|error| SymbolError(format!("cannot list symbols: {error}")))?;
            if !entry
                .file_type()
                .map_err(|error| SymbolError(format!("cannot list symbols: {error}")))?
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
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    if std::time::Instant::now() >= deadline {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::WouldBlock,
                            format!("timed out waiting for lock {}", path.display()),
                        ));
                    }
                    std::thread::sleep(LOCK_POLL);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// The symbol naming rules plus file-name safety (no path separators).
fn validate_store_name(name: &str) -> Result<(), SymbolError> {
    validate_name("symbol", name).map_err(|error| SymbolError(error.0))?;
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(SymbolError(format!(
            "symbol name '{name}' is not a safe file name"
        )));
    }
    Ok(())
}
