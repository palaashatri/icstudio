//! Revision-checked transactions + write-ahead snapshot journal.
//!
//! Rust port of `dev.icstudio.command` (`ProjectCommand`, `AddLibrary`, `AddCell`,
//! `AddView`, `CommandBus`, `Journal`, `TransactionalProjectService`, `CommitFailpoint`)
//! per ADR-0002, matching `schemas/project-v1.txt` persistence protocol.
//! No `unsafe`. Conformance-first vs Java + `rust-oracle`.

use std::io;
use std::path::{Path, PathBuf};

use icstudio_project::{Project, ProjectError, ProjectStore, Revision, STATE_DIRECTORY};

/// `ProjectCommand`: typed project mutation applied to an immutable value.
pub trait ProjectCommand {
    fn apply(&self, project: &Project) -> Result<Project, ProjectError>;
}

/// `AddLibrary`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddLibrary {
    pub name: String,
}

/// `AddCell`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddCell {
    pub library: String,
    pub name: String,
}

/// `AddView`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddView {
    pub library: String,
    pub cell: String,
    pub name: String,
    pub kind: String,
}

impl ProjectCommand for AddLibrary {
    fn apply(&self, project: &Project) -> Result<Project, ProjectError> {
        project.with_library_added(self.name.clone())
    }
}

impl ProjectCommand for AddCell {
    fn apply(&self, project: &Project) -> Result<Project, ProjectError> {
        project.with_cell_added(&self.library, self.name.clone())
    }
}

impl ProjectCommand for AddView {
    fn apply(&self, project: &Project) -> Result<Project, ProjectError> {
        project.with_view_added(
            &self.library,
            &self.cell,
            self.name.clone(),
            self.kind.clone(),
        )
    }
}

/// `CommandBus`. Applies an ordered batch atomically; `next.revision = project.revision.next()`.
pub struct CommandBus;

impl CommandBus {
    /// `CommandBus.apply`.
    pub fn apply(
        project: &Project,
        commands: &[Box<dyn ProjectCommand>],
    ) -> Result<Project, CommandError> {
        if commands.is_empty() {
            return Err(CommandError::Invalid(
                "transaction must contain at least one command".into(),
            ));
        }
        let mut next = project.clone();
        for command in commands {
            next = command.apply(&next).map_err(CommandError::Project)?;
        }
        let revision = project.revision.next().map_err(CommandError::Revision)?;
        Ok(next.with_revision(revision))
    }
}

/// `CommitFailpoint`. Test-only interruption points.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommitFailpoint {
    #[default]
    None,
    /// `AFTER_JOURNAL_READY`.
    AfterJournalReady,
}

/// `Journal`. Write-ahead snapshot journal compatible with the M1 persistence protocol.
pub struct Journal {
    root: PathBuf,
}

/// `Journal.JOURNAL_DIRECTORY`.
pub const JOURNAL_DIRECTORY: &str = "journal";

impl Journal {
    /// `new Journal`: creates `<root>/.icstudio/journal`. Root normalized.
    pub fn new(root: &Path) -> io::Result<Self> {
        let root = normalize_abs(root);
        std::fs::create_dir_all(journal_path(&root))?;
        Ok(Self { root })
    }

    /// `Journal.publish`: write+fsync `.tmp`, atomic move to `revision-NNNN.ready`.
    pub fn publish(&self, next: &Project) -> io::Result<PathBuf> {
        let stem = format!("revision-{}", padded_revision(next.revision));
        let directory = journal_path(&self.root);
        let temporary = directory.join(format!("{stem}.tmp"));
        let ready = directory.join(format!("{stem}.ready"));

        write_synced(&temporary, &icstudio_project::ProjectCodec::encode(next))?;
        replace_atomic(&temporary, &ready)?;
        Ok(ready)
    }

    /// `Journal.retire`.
    pub fn retire(&self, revision: Revision) -> io::Result<()> {
        match std::fs::remove_file(self.ready_path(revision)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// `Journal.recover`. Removes incomplete `.tmp`; replays `.ready` newer than snapshot; removes `.ready`.
    pub fn recover(root: &Path) -> io::Result<()> {
        let normalized = normalize_abs(root);
        let directory = journal_path(&normalized);
        std::fs::create_dir_all(&directory)?;

        // delete incomplete temporaries
        for entry in list_dir(&directory)? {
            if entry.extension().is_some_and(|e| e == "tmp") {
                let _ = std::fs::remove_file(entry);
            }
        }

        // collect .ready, sort by revision (unsigned)
        let mut ready: Vec<Project> = Vec::new();
        for entry in list_dir(&directory)? {
            if entry.extension().is_some_and(|e| e == "ready") {
                let text = std::fs::read_to_string(&entry)?;
                if let Ok(project) = icstudio_project::ProjectCodec::decode(&text) {
                    ready.push(project);
                }
            }
        }
        ready.sort_by_key(|p| p.revision);

        if !ready.is_empty() {
            let mut store = ProjectStore::open(&normalized).map_err(project_store_io)?;
            for candidate in ready {
                if candidate.revision > store.project().revision {
                    store.save(candidate).map_err(project_store_io)?;
                }
            }
        }

        for entry in list_dir(&directory)? {
            if entry.extension().is_some_and(|e| e == "ready") {
                let _ = std::fs::remove_file(entry);
            }
        }
        Ok(())
    }

    fn ready_path(&self, revision: Revision) -> PathBuf {
        journal_path(&self.root).join(format!("revision-{}.ready", padded_revision(revision)))
    }
}

/// `TransactionalProjectService`. Revision-safe transactional façade shared by UI/CLI/MCP.
pub struct TransactionalProjectService {
    root: PathBuf,
    project: Project,
    journal: Journal,
}

impl TransactionalProjectService {
    /// `TransactionalProjectService.open`: `Journal.recover` then open.
    pub fn open(root: &Path) -> Result<Self, CommandError> {
        Journal::recover(root).map_err(CommandError::Io)?;
        let store = ProjectStore::open(root).map_err(CommandError::Store)?;
        let project = store.project().clone();
        let root = store.root().to_path_buf();
        let journal = Journal::new(&root).map_err(CommandError::Io)?;
        Ok(Self {
            root,
            project,
            journal,
        })
    }

    /// `TransactionalProjectService.create`.
    pub fn create(
        root: &Path,
        name: impl Into<String>,
        id: icstudio_project::ObjectId,
    ) -> Result<Self, CommandError> {
        let store = ProjectStore::create(root, name, id).map_err(CommandError::Store)?;
        let project = store.project().clone();
        let root = store.root().to_path_buf();
        let journal = Journal::new(&root).map_err(CommandError::Io)?;
        Ok(Self {
            root,
            project,
            journal,
        })
    }

    /// `TransactionalProjectService.root`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `TransactionalProjectService.snapshot`.
    pub fn snapshot(&self) -> icstudio_project::ProjectSnapshot {
        self.project.snapshot()
    }

    /// `TransactionalProjectService.commit`.
    pub fn commit(
        &mut self,
        expected_revision: Revision,
        request_id: &str,
        actor: &str,
        commands: &[Box<dyn ProjectCommand>],
        failpoint: CommitFailpoint,
    ) -> Result<Revision, CommandError> {
        require_non_blank("request_id", request_id)?;
        require_non_blank("actor", actor)?;

        if expected_revision != self.project.revision {
            return Err(CommandError::RevisionConflict {
                expected: expected_revision.to_unsigned_string(),
                current: self.project.revision.to_unsigned_string(),
            });
        }

        let next = CommandBus::apply(&self.project, commands)?;

        self.journal.publish(&next).map_err(CommandError::Io)?;

        if failpoint == CommitFailpoint::AfterJournalReady {
            return Err(CommandError::InjectedTermination);
        }

        // persist snapshot
        let mut store = ProjectStore::open(&self.root).map_err(CommandError::Store)?;
        store.save(next.clone()).map_err(CommandError::Store)?;
        self.journal
            .retire(next.revision)
            .map_err(CommandError::Io)?;
        self.project = next.clone();
        Ok(next.revision)
    }
}

/// Error type for transactions.
#[derive(Debug)]
pub enum CommandError {
    Invalid(String),
    Project(ProjectError),
    Revision(icstudio_project::RevisionError),
    RevisionConflict {
        expected: String,
        current: String,
    },
    Io(io::Error),
    Store(icstudio_project::ProjectStoreError),
    /// `CommitFailpoint.AFTER_JOURNAL_READY` injected `IOException`.
    InjectedTermination,
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommandError::Invalid(m) => write!(f, "{m}"),
            CommandError::Project(e) => write!(f, "{e}"),
            CommandError::Revision(e) => write!(f, "{e}"),
            CommandError::RevisionConflict { expected, current } => {
                write!(
                    f,
                    "revision conflict: expected {expected}, current {current}"
                )
            }
            CommandError::Io(e) => write!(f, "{e}"),
            CommandError::Store(e) => write!(f, "{e}"),
            CommandError::InjectedTermination => {
                write!(f, "injected termination after journal publication")
            }
        }
    }
}

impl std::error::Error for CommandError {}

impl From<io::Error> for CommandError {
    fn from(e: io::Error) -> Self {
        CommandError::Io(e)
    }
}

fn require_non_blank(field: &str, value: &str) -> Result<(), CommandError> {
    if value.trim().is_empty() {
        return Err(CommandError::Invalid(format!(
            "transaction {field} must not be empty"
        )));
    }
    Ok(())
}

fn journal_path(root: &Path) -> PathBuf {
    root.join(STATE_DIRECTORY).join(JOURNAL_DIRECTORY)
}

/// `Journal.paddedRevision`: zero-pad to 20 digits.
fn padded_revision(revision: Revision) -> String {
    let s = revision.to_unsigned_string();
    format!("{}{}", "0".repeat(20usize.saturating_sub(s.len())), s)
}

/// Map `ProjectStoreError` to `io::Error`.
fn project_store_io(e: icstudio_project::ProjectStoreError) -> io::Error {
    match e {
        icstudio_project::ProjectStoreError::Io(e) => e,
        icstudio_project::ProjectStoreError::Invalid(p) => {
            io::Error::new(io::ErrorKind::InvalidData, p.to_string())
        }
    }
}

/// `Files.list`.
fn list_dir(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(directory)? {
        out.push(entry?.path());
    }
    Ok(out)
}

/// write+fsync (`FileChannel.force(true)`).
fn write_synced(path: &Path, contents: &str) -> io::Result<()> {
    use std::io::Write;
    let mut channel = std::fs::File::create(path)?;
    channel.write_all(contents.as_bytes())?;
    channel.flush()?;
    channel.sync_all()?;
    Ok(())
}

/// atomic rename w/ replace + portable fallback.
fn replace_atomic(temporary: &Path, destination: &Path) -> io::Result<()> {
    match std::fs::rename(temporary, destination) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = std::fs::remove_file(destination);
            std::fs::rename(temporary, destination)
        }
    }
}

/// `root.toAbsolutePath().normalize()`.
fn normalize_abs(root: &Path) -> PathBuf {
    let absolute = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(root))
            .unwrap_or_else(|_| root.to_path_buf())
    };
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
