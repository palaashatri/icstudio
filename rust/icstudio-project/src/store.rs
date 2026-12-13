//! `ProjectStore`. Mirrors `ProjectStore` paths + durable snapshot primitive.
//!
//! `<root>/.icstudio/project.icst`. Deterministic snapshot; write-ahead journaling
//! + crash recovery live in `icstudio-command::Journal` (mirroring the Java split).

use std::io;
use std::path::{Path, PathBuf};

use crate::{Project, ProjectCodec, ProjectError, ProjectSnapshot};

/// `ProjectStore.STATE_DIRECTORY`.
pub const STATE_DIRECTORY: &str = ".icstudio";
/// `ProjectStore.SNAPSHOT_FILE`.
pub const SNAPSHOT_FILE: &str = "project.icst";
/// `ProjectStore.SNAPSHOT_TEMP_FILE`.
pub const SNAPSHOT_TEMP_FILE: &str = "project.icst.tmp";
/// Journal directory inside `.icstudio`. Mirrors
/// `icstudio-command::JOURNAL_DIRECTORY`; duplicated as a literal
/// because `icstudio-command` depends on this crate, so this crate
/// cannot import the constant (dependency cycle).
pub(crate) const JOURNAL_DIRECTORY: &str = "journal";
/// Extension of a published manager-journal intent record
/// (`revision-<20-digit>.mgrready`, see `icstudio-command`'s
/// `ManagerIntent`). Only the published record counts: an
/// in-progress publish is `*.mgrready.tmp`, whose extension is
/// `tmp`.
pub(crate) const MANAGER_INTENT_EXTENSION: &str = "mgrready";

/// Fails closed when a manager-journal intent is pending recovery
/// under `root`: returns an `InvalidData` error naming the earliest
/// pending intent revision. A missing journal directory (or one
/// with no `.mgrready` record) is no pending intent and succeeds;
/// any other directory-read failure propagates as an I/O error so
/// the caller refuses rather than writing blind.
///
/// This is the project-layer half of the manager-commit recovery
/// gate (`icstudio-command`'s `recover_locked` deferral): recovery
/// retries a deferred intent on open and refuses manager commits
/// while it is pending, and direct registry saves refuse here, so
/// a direct write can never be silently overwritten when the
/// intent later rolls forward. Only the intent *file name* is read
/// (for the revision in the message); the payload format stays
/// owned by `icstudio-command`, and any `.mgrready` name counts,
/// parseable or not. Callers are expected to hold the project
/// commit lock (all CLI/MCP/UI direct writers do), which serializes
/// this check against an in-flight manager commit publishing its
/// intent.
pub(crate) fn ensure_no_pending_manager_intent(root: &Path) -> io::Result<()> {
    let directory = ProjectStore::state_path(root).join(JOURNAL_DIRECTORY);
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    let mut pending: Vec<(u64, String)> = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|ext| ext == MANAGER_INTENT_EXTENSION)
        {
            pending.push(pending_intent_key(&path));
        }
    }
    if pending.is_empty() {
        return Ok(());
    }
    pending.sort();
    let (_, label) = &pending[0];
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "manager journal recovery pending: manager intent revision {label} \
             has not been applied yet; direct registry write refused until \
             recovery completes it (fix the registry write failure, then \
             reopen or recover the project and retry)"
        ),
    ))
}

/// Sort/display key for one pending intent file: the revision
/// parsed from `revision-<digits>.mgrready` (normalized, so the
/// earliest intent sorts first), or the full file name when the
/// name does not parse (still pending, still refused).
fn pending_intent_key(path: &Path) -> (u64, String) {
    let fallback = || {
        (
            u64::MAX,
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string()),
        )
    };
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return fallback();
    };
    let Some(digits) = stem.strip_prefix("revision-") else {
        return fallback();
    };
    match digits.parse::<u64>() {
        Ok(revision) => (revision, revision.to_string()),
        Err(_) => fallback(),
    }
}

/// Error opening a project snapshot from disk.
#[derive(Debug)]
pub enum ProjectStoreError {
    Io(std::io::Error),
    Invalid(ProjectError),
}

impl std::fmt::Display for ProjectStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProjectStoreError::Io(e) => write!(f, "project file error: {e}"),
            ProjectStoreError::Invalid(e) => write!(f, "invalid project: {e}"),
        }
    }
}

impl std::error::Error for ProjectStoreError {}

impl From<std::io::Error> for ProjectStoreError {
    fn from(e: std::io::Error) -> Self {
        ProjectStoreError::Io(e)
    }
}

/// `ProjectStore`. `root` normalized; holds in-memory `project`.
pub struct ProjectStore {
    root: PathBuf,
    project: Project,
}

impl ProjectStore {
    /// `ProjectStore.statePath`.
    pub fn state_path(root: &Path) -> PathBuf {
        root.join(STATE_DIRECTORY)
    }

    /// Path to the snapshot file inside a project root (`ProjectStore.snapshotPath`).
    pub fn snapshot_path(root: &Path) -> PathBuf {
        Self::state_path(root).join(SNAPSHOT_FILE)
    }

    /// Path to the snapshot staging temp file.
    pub fn snapshot_temp_path(root: &Path) -> PathBuf {
        Self::state_path(root).join(SNAPSHOT_TEMP_FILE)
    }

    /// Read-only open of `<root>/.icstudio/project.icst` -> `ProjectSnapshot`.
    ///
    /// Does NOT run `Journal.recover`; reads the authoritative snapshot file only.
    pub fn open_snapshot(root: &Path) -> Result<ProjectSnapshot, ProjectStoreError> {
        let text = std::fs::read_to_string(Self::snapshot_path(root))?;
        let project = ProjectCodec::decode(&text).map_err(ProjectStoreError::Invalid)?;
        Ok(project.snapshot())
    }

    /// `ProjectStore.open`. Reads + decodes the snapshot; no journal recovery here.
    pub fn open(root: &Path) -> Result<Self, ProjectStoreError> {
        let normalized = normalize(root);
        let snapshot = Self::snapshot_path(&normalized);
        if !snapshot.is_file() {
            return Err(ProjectStoreError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no project exists at {}", normalized.display()),
            )));
        }
        let text = std::fs::read_to_string(&snapshot)?;
        let project = ProjectCodec::decode(&text).map_err(ProjectStoreError::Invalid)?;
        Ok(Self {
            root: normalized,
            project,
        })
    }

    /// `ProjectStore.create`. Writes an empty project snapshot; fails if one exists.
    pub fn create(
        root: &Path,
        name: impl Into<String>,
        id: crate::ObjectId,
    ) -> Result<Self, ProjectStoreError> {
        let normalized = normalize(root);
        std::fs::create_dir_all(Self::state_path(&normalized))?;
        if Self::snapshot_path(&normalized).exists() {
            return Err(ProjectStoreError::Io(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("project already exists at {}", normalized.display()),
            )));
        }
        let project = Project::restore(id, name.into(), crate::Revision::ZERO, Default::default())
            .map_err(ProjectStoreError::Invalid)?;
        write_snapshot(&normalized, &ProjectCodec::encode(&project))?;
        Ok(Self {
            root: normalized,
            project,
        })
    }

    /// `ProjectStore.root`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `ProjectStore.project`.
    pub fn project(&self) -> &Project {
        &self.project
    }

    /// `ProjectStore.snapshot`.
    pub fn snapshot(&self) -> ProjectSnapshot {
        self.project.snapshot()
    }

    /// `ProjectStore.save`. Rejects replacing a project with a different id. Durable atomic-ish rename.
    pub fn save(&mut self, next: Project) -> Result<(), ProjectStoreError> {
        if self.project.id != next.id {
            return Err(ProjectStoreError::Invalid(ProjectError::new(
                "cannot replace a project with a different project id",
            )));
        }
        write_snapshot(&self.root, &ProjectCodec::encode(&next))?;
        self.project = next;
        Ok(())
    }
}

/// `ProjectStore.writeSnapshot`: create dirs, write+fsync temp, atomic rename (replace).
pub fn write_snapshot(root: &Path, contents: &str) -> Result<(), ProjectStoreError> {
    let state = ProjectStore::state_path(root);
    std::fs::create_dir_all(&state)?;
    let temporary = ProjectStore::snapshot_temp_path(root);
    let snapshot = ProjectStore::snapshot_path(root);

    {
        use std::io::Write;
        let mut channel = std::fs::File::create(&temporary)?;
        channel.write_all(contents.as_bytes())?;
        channel.flush()?;
        channel.sync_all()?;
    }

    replace_atomic(&temporary, &snapshot)?;
    Ok(())
}

/// `Files.move(..., ATOMIC_MOVE, REPLACE_EXISTING)` with portable fallback.
pub fn replace_atomic(temporary: &Path, destination: &Path) -> io::Result<()> {
    match std::fs::rename(temporary, destination) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Windows `rename` does not replace an existing destination.
            let _ = std::fs::remove_file(destination);
            std::fs::rename(temporary, destination)
        }
    }
}

/// `root.toAbsolutePath().normalize()`.
fn normalize(root: &Path) -> PathBuf {
    let absolute = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(root))
            .unwrap_or_else(|_| root.to_path_buf())
    };
    // Lexical normalization of `.`/`..` components.
    let mut out = PathBuf::new();
    for component in absolute.components() {
        use std::path::Component::*;
        match component {
            CurDir => {}
            ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}
