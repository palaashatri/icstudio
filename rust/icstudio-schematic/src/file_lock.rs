//! Cross-process exclusive lock built from an atomically created lock file.
//!
//! Shared by [`crate::store::SchematicStore`] and
//! [`crate::symbol::store::SymbolStore`] so both handle Windows delete-pending
//! `PermissionDenied` contention identically.

use std::fs;
use std::path::PathBuf;

const LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
const LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(1);

/// Cross-process exclusive lock built from an atomically created lock file.
///
/// `std` exposes no portable file locking and the crates forbid `unsafe`, so
/// the lock is a `create_new` sentinel: whoever creates it owns the critical
/// section and removes it on drop.
pub(crate) struct FileLock {
    path: PathBuf,
}

impl FileLock {
    pub(crate) fn acquire(path: PathBuf) -> std::io::Result<Self> {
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
pub(crate) fn lock_is_contended(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::AlreadyExists
        || (cfg!(windows) && error.kind() == std::io::ErrorKind::PermissionDenied)
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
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
