//! Layout file store: `.icstudio/layouts/<name>.gds` GDSII streams.
//!
//! A stored layout is keyed by its GDSII library name, so `save`, `open`, and
//! `list` round trip without aliasing. Names are restricted components
//! (`[A-Za-z0-9_.-]`, 1..=128 bytes, never `.` or `..`), which keeps every
//! store operation inside the layouts directory.
//!
//! Every layout also has a revision sidecar `<name>.rev` holding one unsigned
//! 64-bit integer. Saves are revision checked: [`LayoutStore::save_at`]
//! replaces the stream (and bumps the sidecar to `expected_revision + 1`) only
//! when the stored revision equals the caller's expected revision;
//! [`LayoutStore::open`] returns the layout and its revision together.
//! [`LayoutStore::save`] is the unchecked compatibility entry point: it saves
//! at whatever revision is currently stored. A layout without a sidecar
//! (written before revisions existed) reads as revision 0.
//!
//! Saves are crash safe through a per-layout write-ahead journal:
//! `<root>/.icstudio/layouts/journal/<name>/revision-<20-digit>.ready` is
//! written (temporary file, fsync, atomic rename) before the stream/revision
//! pair and retired after both are in place. [`LayoutStore::recover`] replays a
//! ready entry only when its revision is newer than the stored one, so a
//! process that died between the journal and the pair is completed, while a
//! fully written save is merely retired. The stream is renamed before the
//! revision, so an interrupted save leaves the journal newer than the sidecar
//! and is always replayable.
//!
//! [`LayoutStore::undo`] and [`LayoutStore::redo`] walk a bounded history
//! (`<name>.history`, at most [`MAX_HISTORY_ENTRIES`] states) recording each
//! committed revision with its operation description, a digest of the state,
//! and the previous state. Both are revision checked and journaled like a
//! save, so recovery treats them as ordinary commits and revisions only ever
//! move forward.
//!
//! A layout may also have a technology sidecar `<name>.tech` holding the
//! stored technology name (exact bytes, no newline) it is attached to. The
//! sidecar is orthogonal to the stream, revision, history, and journal:
//! `save_at`, `save`, undo/redo, and [`LayoutStore::recover`] never read or
//! write it, and [`LayoutStore::set_technology`] never bumps the revision. A
//! missing or blank sidecar reads as no attachment
//! ([`LayoutStore::technology`] returns `None`), whereas a corrupt one is a
//! named error. Only syntax is checked here: whether the named technology
//! exists in [`crate::TechnologyStore`] is the attach entry points' concern,
//! not this store's.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::layout::{Layout, LayoutError, read_stored_gds, write_gds};
use crate::names::ProjectNames;
use crate::store::{STATE_DIRECTORY, replace_atomic};

/// Directory under `.icstudio` holding stored layouts.
pub const LAYOUTS_DIRECTORY: &str = "layouts";
/// File extension of a stored GDSII stream.
pub const GDS_EXTENSION: &str = "gds";
/// File extension of a stored layout revision sidecar.
pub const REVISION_EXTENSION: &str = "rev";
/// File extension of the bounded undo/redo history.
pub const HISTORY_EXTENSION: &str = "history";
/// File extension of a stored layout's technology sidecar.
pub const TECHNOLOGY_EXTENSION: &str = "tech";
/// Directory under the layouts directory holding the write-ahead journal.
pub const JOURNAL_DIRECTORY: &str = "journal";
/// Maximum number of states retained by one layout's undo/redo history.
pub const MAX_HISTORY_ENTRIES: usize = 64;

const HISTORY_MAGIC: &str = "ICSTUDIO_LAYOUT_HISTORY 1";
const JOURNAL_MAGIC: &str = "ICSTUDIO_LAYOUT_JOURNAL 1";
const READY_EXTENSION: &str = "ready";
const JOURNAL_TEMP_EXTENSION: &str = "tmp";

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Error opening, validating, or writing a stored layout.
#[derive(Debug)]
pub enum LayoutStoreError {
    Io(io::Error),
    Layout(LayoutError),
    InvalidName(String),
    /// The caller's expected revision does not match the stored one.
    RevisionConflict {
        expected: u64,
        current: u64,
    },
    /// The revision sidecar is unreadable as an unsigned 64-bit integer.
    InvalidRevision(String),
    /// The technology sidecar is unreadable as a stored technology name.
    InvalidTechnology(String),
    /// The history or journal file is unreadable or inconsistent.
    InvalidHistory(String),
    /// There is no earlier state to restore.
    NothingToUndo(String),
    /// There is no later state to restore.
    NothingToRedo(String),
    /// No stored layout has the requested revision.
    NoLayoutAtRevision(u64),
    /// More than one stored layout has the requested revision.
    AmbiguousRevision {
        revision: u64,
        layouts: String,
    },
    /// Test-only injected crash point.
    InjectedTermination(&'static str),
}

impl std::fmt::Display for LayoutStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LayoutStoreError::Io(error) => write!(f, "layout file error: {error}"),
            LayoutStoreError::Layout(error) => write!(f, "invalid layout: {}", error.0),
            LayoutStoreError::InvalidName(message) => f.write_str(message),
            LayoutStoreError::RevisionConflict { expected, current } => {
                write!(
                    f,
                    "revision conflict: expected {expected}, current {current}"
                )
            }
            LayoutStoreError::InvalidRevision(message) => f.write_str(message),
            LayoutStoreError::InvalidTechnology(message) => f.write_str(message),
            LayoutStoreError::InvalidHistory(message) => f.write_str(message),
            LayoutStoreError::NothingToUndo(name) => {
                write!(f, "nothing to undo for layout '{name}'")
            }
            LayoutStoreError::NothingToRedo(name) => {
                write!(f, "nothing to redo for layout '{name}'")
            }
            LayoutStoreError::NoLayoutAtRevision(revision) => {
                write!(f, "no layout is stored at revision {revision}")
            }
            LayoutStoreError::AmbiguousRevision { revision, layouts } => write!(
                f,
                "revision {revision} is ambiguous across layouts {layouts}"
            ),
            LayoutStoreError::InjectedTermination(point) => {
                write!(f, "injected termination at {point}")
            }
        }
    }
}

impl std::error::Error for LayoutStoreError {}

impl From<io::Error> for LayoutStoreError {
    fn from(error: io::Error) -> Self {
        LayoutStoreError::Io(error)
    }
}

impl From<LayoutError> for LayoutStoreError {
    fn from(error: LayoutError) -> Self {
        LayoutStoreError::Layout(error)
    }
}

/// Undo/redo availability of one stored layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistorySummary {
    /// Retained states in the timeline.
    pub entries: usize,
    /// Index of the current state.
    pub cursor: usize,
    /// Whether an earlier state exists.
    pub can_undo: bool,
    /// Whether a later state exists.
    pub can_redo: bool,
    /// Operation that produced the current state (what an undo would leave).
    pub current_operation: Option<String>,
    /// Operation that produced the next state (what a redo would restore).
    pub redo_operation: Option<String>,
}

/// Durable store of GDSII layouts under a project root.
pub struct LayoutStore;

impl LayoutStore {
    /// `<project>/.icstudio/layouts`.
    pub fn root(project: &Path) -> PathBuf {
        project.join(STATE_DIRECTORY).join(LAYOUTS_DIRECTORY)
    }

    /// Validated file-name stem shared by the stream and the sidecar.
    fn checked_name(name: &str) -> Result<String, LayoutStoreError> {
        let checked = ProjectNames::component("layout", name.to_string())
            .map_err(|error| LayoutStoreError::InvalidName(error.to_string()))?;
        if checked == "." || checked == ".." {
            return Err(LayoutStoreError::InvalidName(format!(
                "layout name '{checked}' is not a file name"
            )));
        }
        Ok(checked)
    }

    /// Validated technology name stored in a layout's sidecar.
    ///
    /// Mirrors `TechnologyStore::checked_name` in `tech_store` (that helper
    /// is private there, so the rule is mirrored here): the same restricted
    /// component (`[A-Za-z0-9_.-]`, 1..=128 bytes, never `.` or `..`).
    fn checked_technology_name(name: &str) -> Result<String, LayoutStoreError> {
        Self::valid_technology_name(name).map_err(LayoutStoreError::InvalidName)
    }

    /// [`LayoutStore::checked_technology_name`] with the rejection reason as
    /// a plain message, for reuse by the sidecar reader.
    fn valid_technology_name(name: &str) -> Result<String, String> {
        let checked = ProjectNames::component("technology", name.to_string())
            .map_err(|error| error.to_string())?;
        if checked == "." || checked == ".." {
            return Err(format!("technology name '{checked}' is not a file name"));
        }
        Ok(checked)
    }

    /// Path of the stored layout `name`, validating the name first.
    pub fn path(project: &Path, name: &str) -> Result<PathBuf, LayoutStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{GDS_EXTENSION}")))
    }

    /// Path of the revision sidecar of the stored layout `name`.
    pub fn revision_path(project: &Path, name: &str) -> Result<PathBuf, LayoutStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{REVISION_EXTENSION}")))
    }

    /// Path of the undo/redo history of the stored layout `name`.
    pub fn history_path(project: &Path, name: &str) -> Result<PathBuf, LayoutStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{HISTORY_EXTENSION}")))
    }

    /// Path of the technology sidecar of the stored layout `name`.
    pub fn technology_path(project: &Path, name: &str) -> Result<PathBuf, LayoutStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(format!("{checked}.{TECHNOLOGY_EXTENSION}")))
    }

    /// Directory holding the write-ahead journal of `name`.
    pub fn journal_path(project: &Path, name: &str) -> Result<PathBuf, LayoutStoreError> {
        let checked = Self::checked_name(name)?;
        Ok(Self::root(project).join(JOURNAL_DIRECTORY).join(checked))
    }

    /// Reads the stored revision; a missing sidecar is revision 0.
    fn stored_revision(sidecar: &Path) -> Result<u64, LayoutStoreError> {
        match std::fs::read_to_string(sidecar) {
            Ok(text) => text.trim().parse::<u64>().map_err(|_| {
                LayoutStoreError::InvalidRevision(format!(
                    "layout revision file '{}' is not an unsigned 64-bit integer: {:?}",
                    sidecar.display(),
                    text
                ))
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error.into()),
        }
    }

    /// Current revision of a stored layout (`0` when no sidecar exists).
    pub fn revision(project: &Path, name: &str) -> Result<u64, LayoutStoreError> {
        Self::stored_revision(&Self::revision_path(project, name)?)
    }

    /// Stored technology name attached to a layout (`None` when unattached).
    ///
    /// Reads `<name>.tech`: a missing file, or one holding only whitespace,
    /// is `None`; surrounding whitespace in a hand-edited file is trimmed.
    /// Non-UTF-8 content, or content that is not a valid technology name, is
    /// [`LayoutStoreError::InvalidTechnology`] naming the layout. The named
    /// technology's existence is not checked here.
    pub fn technology(
        project: &Path,
        layout_name: &str,
    ) -> Result<Option<String>, LayoutStoreError> {
        let path = Self::technology_path(project, layout_name)?;
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let text = std::str::from_utf8(&bytes).map_err(|error| {
            LayoutStoreError::InvalidTechnology(format!(
                "layout '{layout_name}' technology file '{}' is not valid UTF-8: {error}",
                path.display()
            ))
        })?;
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let checked = Self::valid_technology_name(trimmed).map_err(|reason| {
            LayoutStoreError::InvalidTechnology(format!(
                "layout '{layout_name}' technology file '{}' is not a valid technology name: {reason}",
                path.display()
            ))
        })?;
        Ok(Some(checked))
    }

    /// Attaches `technology` to a layout, or detaches it with `None`.
    ///
    /// `Some(name)` validates the technology name (same rule as
    /// [`crate::TechnologyStore`] names) and writes it atomically -- a synced
    /// temporary sibling renamed onto `<layout>.tech`, exact bytes, no
    /// newline. No journal is written: a crash before the rename leaves the
    /// previous sidecar (or none) in place, which reads back as the old
    /// attachment or `None` (the workspace fallback), never as a torn name.
    /// `None` removes the sidecar if present and is idempotent. Only syntax
    /// is checked: whether the technology exists in
    /// [`crate::TechnologyStore`] is for attach entry points to verify.
    /// This never touches the stream, revision, history, or journal, so it
    /// does not bump the layout revision.
    pub fn set_technology(
        project: &Path,
        layout_name: &str,
        technology: Option<&str>,
    ) -> Result<(), LayoutStoreError> {
        let destination = Self::technology_path(project, layout_name)?;
        let Some(technology) = technology else {
            return match std::fs::remove_file(&destination) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            };
        };
        // Validate before any file or directory is touched.
        let checked = Self::checked_technology_name(technology)?;
        std::fs::create_dir_all(Self::root(project))?;
        let temporary = temporary_sibling(&destination, TECHNOLOGY_EXTENSION);
        write_synced(&temporary, checked.as_bytes())?;
        if let Err(error) = replace_atomic(&temporary, &destination) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error.into());
        }
        Ok(())
    }

    /// Writes `layout` at the currently stored revision; returns the stored path.
    ///
    /// Compatibility entry point for callers that do not participate in
    /// revision checking. Prefer [`LayoutStore::save_at`].
    pub fn save(project: &Path, layout: &Layout) -> Result<PathBuf, LayoutStoreError> {
        let destination = Self::path(project, &layout.name)?;
        let current = Self::revision(project, &layout.name)?;
        Self::save_at(project, current, layout)?;
        Ok(destination)
    }

    /// Writes `layout` when the stored revision equals `expected_revision`.
    ///
    /// On success both the GDSII stream and its `<name>.rev` sidecar hold the
    /// new state at revision `expected_revision + 1`, which is returned. A
    /// stale expectation is rejected with
    /// `revision conflict: expected N, current M` before anything is written.
    pub fn save_at(
        project: &Path,
        expected_revision: u64,
        layout: &Layout,
    ) -> Result<u64, LayoutStoreError> {
        Self::save_at_described(project, expected_revision, layout, "save")
    }

    /// [`LayoutStore::save_at`] recording `description` in the history entry.
    pub fn save_at_described(
        project: &Path,
        expected_revision: u64,
        layout: &Layout,
        description: &str,
    ) -> Result<u64, LayoutStoreError> {
        // Encoding validates the layout before any file is touched.
        let bytes = write_gds(layout)?;
        let sidecar = Self::revision_path(project, &layout.name)?;
        let current = Self::stored_revision(&sidecar)?;
        if current != expected_revision {
            return Err(LayoutStoreError::RevisionConflict {
                expected: expected_revision,
                current,
            });
        }
        let next = expected_revision.checked_add(1).ok_or_else(|| {
            LayoutStoreError::InvalidRevision("layout revision overflow".to_string())
        })?;

        std::fs::create_dir_all(Self::root(project))?;
        let mut history = Self::load_history_for(project, &layout.name, expected_revision)?;
        let cursor_before = history.cursor;
        let entry = JournalEntry {
            revision: next,
            kind: JournalKind::Commit,
            operation: description.to_string(),
            cursor_before,
            // A commit recomputes the cursor from `cursor_before` when replayed.
            cursor_after: cursor_before,
            gds: bytes.clone(),
        };
        let description = description.to_string();
        Self::commit_journaled(project, &layout.name, &entry, &mut history, |history| {
            history.push_commit(next, &description, bytes);
        })?;
        Ok(next)
    }

    /// Restores the previous state of the one stored layout at `expected_revision`.
    ///
    /// The restored state is written as a new revision (`expected + 1`), so
    /// revisions never move backwards. Fails when several layouts share the
    /// revision; use [`LayoutStore::undo_layout`] to name one explicitly.
    pub fn undo(project: &Path, expected_revision: u64) -> Result<(Layout, u64), LayoutStoreError> {
        let name = Self::resolve_at_revision(project, expected_revision)?;
        Self::undo_layout(project, &name, expected_revision)
    }

    /// Restores the next state of the one stored layout at `expected_revision`.
    pub fn redo(project: &Path, expected_revision: u64) -> Result<(Layout, u64), LayoutStoreError> {
        let name = Self::resolve_at_revision(project, expected_revision)?;
        Self::redo_layout(project, &name, expected_revision)
    }

    /// [`LayoutStore::undo`] for the named layout.
    pub fn undo_layout(
        project: &Path,
        name: &str,
        expected_revision: u64,
    ) -> Result<(Layout, u64), LayoutStoreError> {
        Self::step_history(project, name, expected_revision, HistoryStep::Undo)
    }

    /// [`LayoutStore::redo`] for the named layout.
    pub fn redo_layout(
        project: &Path,
        name: &str,
        expected_revision: u64,
    ) -> Result<(Layout, u64), LayoutStoreError> {
        Self::step_history(project, name, expected_revision, HistoryStep::Redo)
    }

    /// Undo/redo availability of a stored layout.
    pub fn history_summary(project: &Path, name: &str) -> Result<HistorySummary, LayoutStoreError> {
        let history = Self::read_history(project, name)?.unwrap_or_default();
        Ok(HistorySummary {
            entries: history.entries.len(),
            cursor: history.cursor,
            can_undo: history.undo_target().is_some(),
            can_redo: history.redo_target().is_some(),
            current_operation: history.current().map(|entry| entry.operation.clone()),
            redo_operation: history.redo_target().map(|entry| entry.operation.clone()),
        })
    }

    /// Finds the unique stored layout whose revision is `expected_revision`.
    fn resolve_at_revision(
        project: &Path,
        expected_revision: u64,
    ) -> Result<String, LayoutStoreError> {
        let mut matches = Vec::new();
        for name in Self::list(project)? {
            if Self::revision(project, &name)? == expected_revision {
                matches.push(name);
            }
        }
        match matches.len() {
            1 => Ok(matches.remove(0)),
            0 => Err(LayoutStoreError::NoLayoutAtRevision(expected_revision)),
            _ => Err(LayoutStoreError::AmbiguousRevision {
                revision: expected_revision,
                layouts: matches.join(", "),
            }),
        }
    }

    /// Shared implementation of undo and redo.
    fn step_history(
        project: &Path,
        name: &str,
        expected_revision: u64,
        step: HistoryStep,
    ) -> Result<(Layout, u64), LayoutStoreError> {
        let sidecar = Self::revision_path(project, name)?;
        let current = Self::stored_revision(&sidecar)?;
        if current != expected_revision {
            return Err(LayoutStoreError::RevisionConflict {
                expected: expected_revision,
                current,
            });
        }
        let next = current.checked_add(1).ok_or_else(|| {
            LayoutStoreError::InvalidRevision("layout revision overflow".to_string())
        })?;

        let mut history = Self::load_history_for(project, name, expected_revision)?;
        let target = match step {
            HistoryStep::Undo => history.undo_target().cloned(),
            HistoryStep::Redo => history.redo_target().cloned(),
        };
        let Some(target) = target else {
            return Err(match step {
                HistoryStep::Undo => LayoutStoreError::NothingToUndo(name.to_string()),
                HistoryStep::Redo => LayoutStoreError::NothingToRedo(name.to_string()),
            });
        };
        // The digest makes a corrupted payload fail loudly instead of
        // silently restoring the wrong state.
        let layout = target.layout(name)?;
        let linked = match step {
            HistoryStep::Undo => history
                .current()
                .is_none_or(|current| current.links_to(&target)),
            HistoryStep::Redo => history
                .current()
                .is_none_or(|current| target.links_to(current)),
        };
        if !linked {
            return Err(LayoutStoreError::InvalidHistory(format!(
                "layout history of '{name}' is inconsistent: the revision chain does not match"
            )));
        }
        let operation = match step {
            HistoryStep::Undo => format!(
                "undo: {}",
                history
                    .current()
                    .map(|entry| entry.operation.as_str())
                    .unwrap_or("edit")
            ),
            HistoryStep::Redo => format!("redo: {}", target.operation),
        };
        let cursor_before = history.cursor;
        let cursor_after = match step {
            HistoryStep::Undo => cursor_before - 1,
            HistoryStep::Redo => cursor_before + 1,
        };
        let entry = JournalEntry {
            revision: next,
            kind: match step {
                HistoryStep::Undo => JournalKind::Undo,
                HistoryStep::Redo => JournalKind::Redo,
            },
            operation,
            cursor_before,
            cursor_after,
            gds: target.gds.clone(),
        };
        Self::commit_journaled(project, name, &entry, &mut history, |history| {
            history.move_cursor(cursor_after, next);
        })?;
        Ok((layout, next))
    }

    /// Publishes the journal, applies the history mutation, and writes the
    /// stream/revision pair, retiring the journal last.
    fn commit_journaled(
        project: &Path,
        name: &str,
        entry: &JournalEntry,
        history: &mut LayoutHistory,
        mutate_history: impl FnOnce(&mut LayoutHistory),
    ) -> Result<(), LayoutStoreError> {
        let ready = Self::publish_journal(project, name, entry)?;
        failpoint(Failpoint::AfterJournalReady)?;
        mutate_history(history);
        Self::write_history(project, name, history)?;
        let destination = Self::path(project, name)?;
        let sidecar = Self::revision_path(project, name)?;
        Self::write_state(&destination, &sidecar, &entry.gds, entry.revision)?;
        Self::retire_journal(&ready)?;
        Ok(())
    }

    /// Writes the journal entry as `revision-<20-digit>.tmp`, fsyncs, renames
    /// it to `.ready`, and returns the ready path.
    fn publish_journal(
        project: &Path,
        name: &str,
        entry: &JournalEntry,
    ) -> Result<PathBuf, LayoutStoreError> {
        let directory = Self::journal_path(project, name)?;
        std::fs::create_dir_all(&directory)?;
        let stem = format!("revision-{:020}", entry.revision);
        let temporary = directory.join(format!("{stem}.{JOURNAL_TEMP_EXTENSION}"));
        let ready = directory.join(format!("{stem}.{READY_EXTENSION}"));
        write_synced(&temporary, &entry.encode())?;
        if let Err(error) = replace_atomic(&temporary, &ready) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error.into());
        }
        Ok(ready)
    }

    fn retire_journal(ready: &Path) -> Result<(), LayoutStoreError> {
        match std::fs::remove_file(ready) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Writes the GDS stream then its revision sidecar, both atomically.
    ///
    /// The stream is renamed before the revision on purpose: an interrupted
    /// write leaves the journal newer than the sidecar, so [`LayoutStore::recover`]
    /// replays it instead of trusting a newer revision with an old stream.
    fn write_state(
        destination: &Path,
        sidecar: &Path,
        bytes: &[u8],
        revision: u64,
    ) -> Result<(), LayoutStoreError> {
        let stream_tmp = temporary_sibling(destination, GDS_EXTENSION);
        let revision_tmp = temporary_sibling(sidecar, REVISION_EXTENSION);
        let staged = (|| -> Result<(), LayoutStoreError> {
            write_synced(&stream_tmp, bytes)?;
            replace_atomic(&stream_tmp, destination)?;
            failpoint(Failpoint::AfterSnapshot)?;
            write_synced(&revision_tmp, revision.to_string().as_bytes())?;
            replace_atomic(&revision_tmp, sidecar)?;
            Ok(())
        })();
        if staged.is_err() {
            let _ = std::fs::remove_file(&stream_tmp);
            let _ = std::fs::remove_file(&revision_tmp);
        }
        staged
    }

    /// Reads a stored layout and the exact bytes it was decoded from.
    pub fn read(project: &Path, name: &str) -> Result<(Layout, Vec<u8>), LayoutStoreError> {
        let path = Self::path(project, name)?;
        let bytes = std::fs::read(&path)?;
        let layout = read_stored_gds(&bytes)?;
        if layout.name != name {
            return Err(LayoutStoreError::InvalidName(format!(
                "stored layout '{name}' contains GDSII library '{}'",
                layout.name
            )));
        }
        Ok((layout, bytes))
    }

    /// Reads a stored layout together with its stored revision.
    pub fn open(project: &Path, name: &str) -> Result<(Layout, u64), LayoutStoreError> {
        let (layout, _) = Self::read(project, name)?;
        let revision = Self::stored_revision(&Self::revision_path(project, name)?)?;
        Ok((layout, revision))
    }

    /// Sorted names of the stored layouts; a missing directory is empty.
    pub fn list(project: &Path) -> Result<Vec<String>, LayoutStoreError> {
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
            if path.extension().and_then(|extension| extension.to_str()) != Some(GDS_EXTENSION) {
                continue;
            }
            if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) {
                names.push(stem.to_string());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Replays every pending journal entry under `project`.
    ///
    /// An entry is applied only when its revision is newer than the stored
    /// revision; entries at or below it are discarded. Incomplete `.tmp`
    /// entries are removed. A missing journal directory is a no-op.
    pub fn recover(project: &Path) -> Result<(), LayoutStoreError> {
        let journal_root = Self::root(project).join(JOURNAL_DIRECTORY);
        let entries = match std::fs::read_dir(&journal_root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if let Some(name) = entry.file_name().to_str()
                && Self::checked_name(name).is_ok()
            {
                names.push(name.to_string());
            }
        }
        names.sort();
        for name in names {
            Self::recover_layout(project, &name)?;
        }
        Ok(())
    }

    fn recover_layout(project: &Path, name: &str) -> Result<(), LayoutStoreError> {
        let directory = Self::journal_path(project, name)?;
        let mut ready = Vec::new();
        let mut remove = Vec::new();
        for entry in std::fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            match path.extension().and_then(|extension| extension.to_str()) {
                Some(READY_EXTENSION) => {
                    if let Ok(bytes) = std::fs::read(&path)
                        && let Ok(entry) = JournalEntry::decode(&bytes)
                    {
                        ready.push(entry);
                    }
                    remove.push(path);
                }
                Some(JOURNAL_TEMP_EXTENSION) => remove.push(path),
                _ => {}
            }
        }
        ready.sort_by_key(|entry| entry.revision);
        for entry in ready {
            let current = Self::revision(project, name)?;
            if entry.revision <= current {
                continue;
            }
            // History first: a crash between the two writes then still
            // leaves the journal pending, and history application is
            // idempotent by revision.
            let mut history = Self::read_history(project, name)?.unwrap_or_default();
            history.apply_journal(&entry);
            Self::write_history(project, name, &history)?;
            let destination = Self::path(project, name)?;
            let sidecar = Self::revision_path(project, name)?;
            Self::write_state(&destination, &sidecar, &entry.gds, entry.revision)?;
        }
        for path in remove {
            let _ = std::fs::remove_file(path);
        }
        Ok(())
    }

    // --- History files -----------------------------------------------------

    /// Loads the history reconciled with the stored revision, seeding a
    /// baseline from the stored layout when the timeline is missing or stale.
    fn load_history_for(
        project: &Path,
        name: &str,
        expected_revision: u64,
    ) -> Result<LayoutHistory, LayoutStoreError> {
        let mut history = Self::read_history(project, name)?.unwrap_or_default();
        // The current entry must describe the stored stream, not merely claim
        // its revision: a writer that bypassed the store advances the sidecar
        // without touching the history.
        let consistent = if expected_revision == 0 {
            history.entries.is_empty()
        } else if history.current_revision() == Some(expected_revision) {
            let (_, bytes) = Self::read(project, name)?;
            history
                .current()
                .is_some_and(|entry| entry.digest == state_digest(&bytes))
        } else {
            false
        };
        if !consistent {
            history = LayoutHistory::default();
            if expected_revision > 0 {
                let (layout, _) = Self::read(project, name)?;
                let gds = write_gds(&layout)?;
                history.push_commit(expected_revision, "baseline", gds);
            }
        }
        Ok(history)
    }

    fn read_history(project: &Path, name: &str) -> Result<Option<LayoutHistory>, LayoutStoreError> {
        let path = Self::history_path(project, name)?;
        match std::fs::read(&path) {
            Ok(bytes) => LayoutHistory::decode(&bytes).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn write_history(
        project: &Path,
        name: &str,
        history: &LayoutHistory,
    ) -> Result<(), LayoutStoreError> {
        std::fs::create_dir_all(Self::root(project))?;
        let path = Self::history_path(project, name)?;
        let temporary = temporary_sibling(&path, HISTORY_EXTENSION);
        write_synced(&temporary, &history.encode())?;
        if let Err(error) = replace_atomic(&temporary, &path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error.into());
        }
        Ok(())
    }
}

/// Direction of one history step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryStep {
    Undo,
    Redo,
}

/// One retained state in a layout's undo/redo timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HistoryEntry {
    /// Store revision this state was last committed at.
    revision: u64,
    /// Description of the operation that produced the state.
    operation: String,
    /// Digest of `gds`, checked before the state is restored.
    digest: String,
    /// Digest of the state before this one (`None` for the oldest entry).
    previous_digest: Option<String>,
    /// Encoded GDSII stream of the state.
    gds: Vec<u8>,
}

impl HistoryEntry {
    fn new(revision: u64, operation: &str, previous_digest: Option<String>, gds: Vec<u8>) -> Self {
        let digest = state_digest(&gds);
        HistoryEntry {
            revision,
            operation: operation.to_string(),
            digest,
            previous_digest,
            gds,
        }
    }

    /// Whether the recorded predecessor digest matches `target`.
    ///
    /// The oldest retained entry has no predecessor and accepts any target.
    fn links_to(&self, target: &HistoryEntry) -> bool {
        self.previous_digest
            .as_deref()
            .is_none_or(|previous| previous == target.digest)
    }

    /// Decodes the retained state, verifying its digest and library name.
    fn layout(&self, name: &str) -> Result<Layout, LayoutStoreError> {
        if state_digest(&self.gds) != self.digest {
            return Err(LayoutStoreError::InvalidHistory(format!(
                "layout history entry at revision {} is corrupt: state digest mismatch",
                self.revision
            )));
        }
        let layout = read_stored_gds(&self.gds)?;
        if layout.name != name {
            return Err(LayoutStoreError::InvalidHistory(format!(
                "layout history entry at revision {} holds '{}', expected '{name}'",
                self.revision, layout.name
            )));
        }
        Ok(layout)
    }
}

/// Bounded linear undo/redo timeline: `entries` are states, `cursor` is current.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LayoutHistory {
    entries: Vec<HistoryEntry>,
    cursor: usize,
}

impl LayoutHistory {
    fn current(&self) -> Option<&HistoryEntry> {
        self.entries.get(self.cursor)
    }

    fn current_revision(&self) -> Option<u64> {
        self.current().map(|entry| entry.revision)
    }

    fn undo_target(&self) -> Option<&HistoryEntry> {
        self.cursor
            .checked_sub(1)
            .and_then(|index| self.entries.get(index))
    }

    fn redo_target(&self) -> Option<&HistoryEntry> {
        self.entries.get(self.cursor + 1)
    }

    /// Appends a committed state, dropping the redo tail and the oldest
    /// entries beyond [`MAX_HISTORY_ENTRIES`].
    fn push_commit(&mut self, revision: u64, operation: &str, gds: Vec<u8>) {
        self.entries.truncate(self.cursor + 1);
        let previous_digest = self.entries.last().map(|entry| entry.digest.clone());
        self.entries
            .push(HistoryEntry::new(revision, operation, previous_digest, gds));
        self.cursor = self.entries.len() - 1;
        while self.entries.len() > MAX_HISTORY_ENTRIES {
            self.entries.remove(0);
            self.cursor = self.cursor.saturating_sub(1);
        }
    }

    /// Moves the cursor to `cursor` and records that the state was committed
    /// at `revision` (undo/redo write old content as a new revision).
    fn move_cursor(&mut self, cursor: usize, revision: u64) {
        self.cursor = cursor;
        if let Some(entry) = self.entries.get_mut(cursor) {
            entry.revision = revision;
        }
    }

    /// Replays a journal entry onto the timeline, idempotently by revision.
    fn apply_journal(&mut self, entry: &JournalEntry) {
        if self
            .current_revision()
            .is_some_and(|revision| revision >= entry.revision)
        {
            return;
        }
        match entry.kind {
            JournalKind::Commit => {
                self.cursor = entry.cursor_before.min(self.entries.len());
                self.push_commit(entry.revision, &entry.operation, entry.gds.clone());
            }
            JournalKind::Undo | JournalKind::Redo => {
                self.move_cursor(
                    entry.cursor_after.min(self.entries.len().saturating_sub(1)),
                    entry.revision,
                );
            }
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(HISTORY_MAGIC.as_bytes());
        out.push(b'\n');
        out.extend_from_slice(format!("cursor {}\n", self.cursor).as_bytes());
        out.extend_from_slice(format!("entries {}\n", self.entries.len()).as_bytes());
        for entry in &self.entries {
            out.extend_from_slice(
                format!(
                    "entry {} {} {} {}\n",
                    entry.revision,
                    entry.digest,
                    entry.previous_digest.as_deref().unwrap_or("-"),
                    escape_token(&entry.operation)
                )
                .as_bytes(),
            );
            out.extend_from_slice(format!("gds {}\n", entry.gds.len()).as_bytes());
            out.extend_from_slice(&entry.gds);
            out.push(b'\n');
        }
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self, LayoutStoreError> {
        let mut cursor = ByteCursor::new(bytes);
        if cursor.line()? != HISTORY_MAGIC {
            return Err(invalid_history("history file has an unknown header"));
        }
        let cursor_index = parse_prefixed(cursor.line()?, "cursor ")?;
        let count: usize = parse_prefixed(cursor.line()?, "entries ")?;
        let mut entries = Vec::with_capacity(count.min(MAX_HISTORY_ENTRIES));
        for _ in 0..count {
            let line = cursor.line()?;
            let mut fields = line.splitn(5, ' ');
            if fields.next() != Some("entry") {
                return Err(invalid_history("history entry line is malformed"));
            }
            let revision = fields
                .next()
                .and_then(|text| text.parse::<u64>().ok())
                .ok_or_else(|| invalid_history("history entry revision is malformed"))?;
            let digest = fields
                .next()
                .ok_or_else(|| invalid_history("history entry digest is missing"))?
                .to_string();
            if digest.len() != 16 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(invalid_history("history entry digest is malformed"));
            }
            let previous_digest = match fields.next().unwrap_or("-") {
                "-" => None,
                previous => {
                    if previous.len() != 16
                        || !previous.bytes().all(|byte| byte.is_ascii_hexdigit())
                    {
                        return Err(invalid_history(
                            "history entry previous digest is malformed",
                        ));
                    }
                    Some(previous.to_string())
                }
            };
            let operation = unescape_token(fields.next().unwrap_or(""));
            let length: usize = parse_prefixed(cursor.line()?, "gds ")?;
            let gds = cursor.take(length)?.to_vec();
            cursor.expect_newline()?;
            entries.push(HistoryEntry {
                revision,
                operation,
                digest,
                previous_digest,
                gds,
            });
        }
        if cursor_index >= entries.len() && !(cursor_index == 0 && entries.is_empty()) {
            return Err(invalid_history("history cursor is out of range"));
        }
        Ok(LayoutHistory {
            entries,
            cursor: cursor_index,
        })
    }
}

// --- Write-ahead journal ---------------------------------------------------

/// What a journal entry will do when replayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JournalKind {
    Commit,
    Undo,
    Redo,
}

impl JournalKind {
    fn text(self) -> &'static str {
        match self {
            JournalKind::Commit => "commit",
            JournalKind::Undo => "undo",
            JournalKind::Redo => "redo",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "commit" => Some(JournalKind::Commit),
            "undo" => Some(JournalKind::Undo),
            "redo" => Some(JournalKind::Redo),
            _ => None,
        }
    }
}

/// One pending durable state transition of a layout.
#[derive(Debug, Clone, PartialEq, Eq)]
struct JournalEntry {
    /// Revision the state will be stored at.
    revision: u64,
    kind: JournalKind,
    operation: String,
    /// History cursor before the transition.
    cursor_before: usize,
    /// History cursor after an undo/redo (unused for commits).
    cursor_after: usize,
    /// Encoded GDSII stream of the new state.
    gds: Vec<u8>,
}

impl JournalEntry {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(JOURNAL_MAGIC.as_bytes());
        out.push(b'\n');
        out.extend_from_slice(format!("revision {}\n", self.revision).as_bytes());
        out.extend_from_slice(format!("kind {}\n", self.kind.text()).as_bytes());
        out.extend_from_slice(format!("operation {}\n", escape_token(&self.operation)).as_bytes());
        out.extend_from_slice(format!("cursor-before {}\n", self.cursor_before).as_bytes());
        out.extend_from_slice(format!("cursor-after {}\n", self.cursor_after).as_bytes());
        out.extend_from_slice(format!("gds {}\n", self.gds.len()).as_bytes());
        out.extend_from_slice(&self.gds);
        out.push(b'\n');
        out
    }

    fn decode(bytes: &[u8]) -> Result<Self, LayoutStoreError> {
        let mut cursor = ByteCursor::new(bytes);
        if cursor.line()? != JOURNAL_MAGIC {
            return Err(invalid_history("journal entry has an unknown header"));
        }
        let revision = parse_prefixed(cursor.line()?, "revision ")?;
        let kind = JournalKind::parse(cursor.line()?.strip_prefix("kind ").unwrap_or_default())
            .ok_or_else(|| invalid_history("journal entry kind is malformed"))?;
        let operation = unescape_token(
            cursor
                .line()?
                .strip_prefix("operation ")
                .unwrap_or_default(),
        );
        let cursor_before = parse_prefixed(cursor.line()?, "cursor-before ")?;
        let cursor_after = parse_prefixed(cursor.line()?, "cursor-after ")?;
        let length: usize = parse_prefixed(cursor.line()?, "gds ")?;
        let gds = cursor.take(length)?.to_vec();
        cursor.expect_newline()?;
        Ok(JournalEntry {
            revision,
            kind,
            operation,
            cursor_before,
            cursor_after,
            gds,
        })
    }
}

// --- Failpoints ------------------------------------------------------------

/// Crash points injectable by tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Failpoint {
    /// Journal entry is durable, nothing else was written.
    AfterJournalReady,
    /// GDS stream is durable, the revision sidecar is not.
    AfterSnapshot,
}

#[cfg(test)]
thread_local! {
    static FAILPOINT: std::cell::Cell<Option<Failpoint>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn set_failpoint(point: Option<Failpoint>) {
    FAILPOINT.with(|cell| cell.set(point));
}

/// Consumes a configured failpoint once, simulating process termination.
fn failpoint(point: Failpoint) -> Result<(), LayoutStoreError> {
    #[cfg(test)]
    {
        let hit = FAILPOINT.with(|cell| {
            if cell.get() == Some(point) {
                cell.set(None);
                true
            } else {
                false
            }
        });
        if hit {
            return Err(LayoutStoreError::InjectedTermination(match point {
                Failpoint::AfterJournalReady => "after journal ready",
                Failpoint::AfterSnapshot => "after snapshot write",
            }));
        }
    }
    #[cfg(not(test))]
    let _ = point;
    Ok(())
}

// --- Small helpers ---------------------------------------------------------

/// Stable 64-bit FNV-1a digest of a state, as lowercase hex.
///
/// FNV-1a is documented and platform independent (unlike `DefaultHasher`),
/// which matters because digests are persisted in the history file. The
/// implementation is shared with review packages via [`crate::content_hash`].
fn state_digest(bytes: &[u8]) -> String {
    crate::content_hash(bytes)
}

/// Escapes one free-text field so it stays on a single line.
fn escape_token(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn unescape_token(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut characters = text.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            out.push(character);
            continue;
        }
        match characters.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn invalid_history(message: &str) -> LayoutStoreError {
    LayoutStoreError::InvalidHistory(message.to_string())
}

fn parse_prefixed<T: std::str::FromStr>(line: &str, prefix: &str) -> Result<T, LayoutStoreError> {
    line.strip_prefix(prefix)
        .and_then(|text| text.parse().ok())
        .ok_or_else(|| invalid_history(&format!("expected '{prefix}<value>', found '{line}'")))
}

/// Sequential reader over an encoded history or journal file.
struct ByteCursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        ByteCursor { bytes, offset: 0 }
    }

    fn line(&mut self) -> Result<&'a str, LayoutStoreError> {
        let rest = &self.bytes[self.offset..];
        let end = rest
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or_else(|| invalid_history("unexpected end of file: missing line terminator"))?;
        let line = std::str::from_utf8(&rest[..end])
            .map_err(|_| invalid_history("file contains invalid UTF-8"))?;
        self.offset += end + 1;
        Ok(line)
    }

    fn take(&mut self, length: usize) -> Result<&'a [u8], LayoutStoreError> {
        let end = self
            .offset
            .checked_add(length)
            .filter(|end| *end <= self.bytes.len())
            .ok_or_else(|| invalid_history("unexpected end of file: truncated payload"))?;
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn expect_newline(&mut self) -> Result<(), LayoutStoreError> {
        match self.bytes.get(self.offset) {
            Some(b'\n') => {
                self.offset += 1;
                Ok(())
            }
            _ => Err(invalid_history("payload is not newline terminated")),
        }
    }
}

/// Unique sibling temporary path for an atomic write.
fn temporary_sibling(destination: &Path, extension: &str) -> PathBuf {
    let sequence = TEMPORARY.fetch_add(1, Ordering::Relaxed);
    let file_name = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("layout");
    destination.with_file_name(format!(
        ".{file_name}.{extension}.tmp.{}.{sequence}",
        std::process::id()
    ))
}

/// Writes and fsyncs one staged file.
fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), LayoutStoreError> {
    use std::io::Write as _;
    let mut file = std::fs::File::create(path)?;
    file.write_all(bytes)?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{Geometry, LayoutCell, LayoutShape, Rect};

    fn temporary(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "icstudio-layout-store-{label}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn sample(name: &str) -> Layout {
        let cell = LayoutCell {
            labels: Vec::new(),
            name: "TOP".to_string(),
            shapes: vec![LayoutShape {
                layer: 1,
                datatype: 0,
                geometry: Geometry::Rectangle(Rect::new(0, 0, 10, 10).unwrap()),
            }],
            instances: Vec::new(),
        };
        let mut cells = std::collections::BTreeMap::new();
        cells.insert("TOP".to_string(), cell);
        Layout {
            name: name.to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    #[test]
    fn save_open_and_list_round_trip() {
        let root = temporary("round-trip");
        assert_eq!(LayoutStore::list(&root).unwrap(), Vec::<String>::new());
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        LayoutStore::save(&root, &sample("beta")).unwrap();
        assert_eq!(LayoutStore::list(&root).unwrap(), ["alpha", "beta"]);
        let (layout, bytes) = LayoutStore::read(&root, "alpha").unwrap();
        assert_eq!(layout, sample("alpha"));
        assert!(!bytes.is_empty());
        assert_eq!(
            LayoutStore::open(&root, "beta").unwrap(),
            (sample("beta"), 1)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn revisions_advance_and_stale_saves_are_rejected() {
        let root = temporary("revision");
        assert_eq!(LayoutStore::save_at(&root, 0, &sample("alpha")).unwrap(), 1);
        assert_eq!(LayoutStore::revision(&root, "alpha").unwrap(), 1);
        assert_eq!(LayoutStore::open(&root, "alpha").unwrap().1, 1);

        let mut moved = sample("alpha");
        moved.cells.get_mut("TOP").unwrap().shapes[0].geometry =
            Geometry::Rectangle(Rect::new(5, 5, 20, 20).unwrap());
        assert_eq!(LayoutStore::save_at(&root, 1, &moved).unwrap(), 2);
        assert_eq!(LayoutStore::open(&root, "alpha").unwrap().0, moved);

        let before = std::fs::read(LayoutStore::path(&root, "alpha").unwrap()).unwrap();
        let error = LayoutStore::save_at(&root, 1, &sample("alpha")).unwrap_err();
        assert_eq!(
            error.to_string(),
            "revision conflict: expected 1, current 2"
        );
        // The rejected save left the stream and the sidecar untouched.
        assert_eq!(
            std::fs::read(LayoutStore::path(&root, "alpha").unwrap()).unwrap(),
            before
        );
        assert_eq!(LayoutStore::revision(&root, "alpha").unwrap(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn compatibility_save_advances_from_the_stored_revision() {
        let root = temporary("compat");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        assert_eq!(LayoutStore::revision(&root, "alpha").unwrap(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_layout_without_a_sidecar_reads_as_revision_zero() {
        let root = temporary("legacy");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        std::fs::remove_file(LayoutStore::revision_path(&root, "alpha").unwrap()).unwrap();
        let (layout, revision) = LayoutStore::open(&root, "alpha").unwrap();
        assert_eq!(layout, sample("alpha"));
        assert_eq!(revision, 0);
        // Saving at the observed revision recreates the sidecar.
        assert_eq!(
            LayoutStore::save_at(&root, revision, &sample("alpha")).unwrap(),
            1
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_corrupt_sidecar_is_rejected() {
        let root = temporary("corrupt");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        std::fs::write(
            LayoutStore::revision_path(&root, "alpha").unwrap(),
            b"not-a-number",
        )
        .unwrap();
        let error = LayoutStore::open(&root, "alpha").unwrap_err();
        assert!(error.to_string().contains("unsigned 64-bit"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn names_must_be_single_safe_components() {
        let root = Path::new("/tmp/project");
        for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
            assert!(
                LayoutStore::path(root, name).is_err(),
                "name '{name}' must be rejected"
            );
            assert!(LayoutStore::revision_path(root, name).is_err());
            assert!(LayoutStore::history_path(root, name).is_err());
            assert!(LayoutStore::journal_path(root, name).is_err());
        }
        assert!(LayoutStore::path(root, "top").is_ok());
        assert!(LayoutStore::path(root, "top-1_v2.gds").is_ok());
        assert_eq!(
            LayoutStore::revision_path(root, "top").unwrap(),
            Path::new("/tmp/project/.icstudio/layouts/top.rev")
        );
        assert_eq!(
            LayoutStore::history_path(root, "top").unwrap(),
            Path::new("/tmp/project/.icstudio/layouts/top.history")
        );
        assert_eq!(
            LayoutStore::journal_path(root, "top").unwrap(),
            Path::new("/tmp/project/.icstudio/layouts/journal/top")
        );
    }

    #[test]
    fn a_mismatched_library_name_is_rejected_on_open() {
        let root = temporary("mismatch");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        let stored = LayoutStore::root(&root).join("alias.gds");
        std::fs::copy(LayoutStore::root(&root).join("alpha.gds"), &stored).unwrap();
        let error = LayoutStore::open(&root, "alias").unwrap_err();
        assert!(error.to_string().contains("contains GDSII library 'alpha'"));
        std::fs::remove_dir_all(root).unwrap();
    }

    // --- Technology sidecar ------------------------------------------------

    #[test]
    fn a_missing_or_blank_technology_sidecar_reads_as_none() {
        let root = temporary("tech-missing");
        // No layouts directory at all.
        assert_eq!(LayoutStore::technology(&root, "alpha").unwrap(), None);
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        let sidecar = LayoutStore::technology_path(&root, "alpha").unwrap();
        assert_eq!(LayoutStore::technology(&root, "alpha").unwrap(), None);

        std::fs::write(&sidecar, b"").unwrap();
        assert_eq!(LayoutStore::technology(&root, "alpha").unwrap(), None);
        std::fs::write(&sidecar, b"  \n\t ").unwrap();
        assert_eq!(LayoutStore::technology(&root, "alpha").unwrap(), None);
        // Surrounding whitespace in a hand-edited file is trimmed.
        std::fs::write(&sidecar, b"  tech1 \n").unwrap();
        assert_eq!(
            LayoutStore::technology(&root, "alpha").unwrap(),
            Some("tech1".to_string())
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn technology_sidecar_round_trips_exact_bytes_and_detach_is_idempotent() {
        let root = temporary("tech-round-trip");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        let sidecar = LayoutStore::technology_path(&root, "alpha").unwrap();
        assert_eq!(
            sidecar,
            root.join(".icstudio").join("layouts").join("alpha.tech")
        );

        LayoutStore::set_technology(&root, "alpha", Some("tech-1_v2")).unwrap();
        assert_eq!(
            LayoutStore::technology(&root, "alpha").unwrap(),
            Some("tech-1_v2".to_string())
        );
        // Exact stored name only: no newline, no decoration.
        assert_eq!(std::fs::read(&sidecar).unwrap(), b"tech-1_v2");

        // Re-attaching replaces the stored name.
        LayoutStore::set_technology(&root, "alpha", Some("other")).unwrap();
        assert_eq!(std::fs::read(&sidecar).unwrap(), b"other");
        assert_eq!(
            LayoutStore::technology(&root, "alpha").unwrap(),
            Some("other".to_string())
        );

        // Detach removes the file; detaching again (or an absent layout's
        // sidecar, or a project with no layouts directory) stays Ok.
        LayoutStore::set_technology(&root, "alpha", None).unwrap();
        assert!(!sidecar.exists());
        assert_eq!(LayoutStore::technology(&root, "alpha").unwrap(), None);
        LayoutStore::set_technology(&root, "alpha", None).unwrap();
        LayoutStore::set_technology(&root, "ghost", None).unwrap();
        let fresh = temporary("tech-detach-fresh");
        LayoutStore::set_technology(&fresh, "alpha", None).unwrap();
        assert!(!LayoutStore::root(&fresh).exists());
        std::fs::remove_dir_all(fresh).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_technology_names_are_rejected_at_set_without_touching_the_file() {
        let root = temporary("tech-invalid-set");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        let sidecar = LayoutStore::technology_path(&root, "alpha").unwrap();
        LayoutStore::set_technology(&root, "alpha", Some("tech1")).unwrap();
        let before = std::fs::read(&sidecar).unwrap();

        let overlong = "a".repeat(129);
        for name in [
            "",
            ".",
            "..",
            "a/b",
            "a\\b",
            "tech 1",
            "téch1",
            overlong.as_str(),
        ] {
            let error = LayoutStore::set_technology(&root, "alpha", Some(name)).unwrap_err();
            assert!(
                matches!(error, LayoutStoreError::InvalidName(_)),
                "name '{name}': {error}"
            );
            assert!(
                error.to_string().contains("technology name"),
                "name '{name}': {error}"
            );
            assert_eq!(std::fs::read(&sidecar).unwrap(), before, "name '{name}'");
            assert_eq!(
                LayoutStore::technology(&root, "alpha").unwrap(),
                Some("tech1".to_string())
            );
        }
        assert_eq!(
            LayoutStore::set_technology(&root, "alpha", Some(".."))
                .unwrap_err()
                .to_string(),
            "technology name '..' is not a file name"
        );

        // A rejected set on a fresh project creates nothing at all.
        let fresh = temporary("tech-invalid-fresh");
        assert!(LayoutStore::set_technology(&fresh, "alpha", Some("a/b")).is_err());
        assert!(!LayoutStore::root(&fresh).exists());
        std::fs::remove_dir_all(fresh).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_corrupt_technology_sidecar_is_a_named_error() {
        let root = temporary("tech-corrupt");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        let sidecar = LayoutStore::technology_path(&root, "alpha").unwrap();

        let cases: Vec<(Vec<u8>, &str)> = vec![
            (vec![0xff, 0xfe], "is not valid UTF-8"),
            (b"bad name!".to_vec(), "is not a valid technology name"),
            (vec![b'a'; 129], "is not a valid technology name"),
            (b"..".to_vec(), "is not a valid technology name"),
            (b"tech1\ntech2".to_vec(), "is not a valid technology name"),
        ];
        for (contents, reason) in cases {
            std::fs::write(&sidecar, &contents).unwrap();
            let error = LayoutStore::technology(&root, "alpha").unwrap_err();
            assert!(
                matches!(error, LayoutStoreError::InvalidTechnology(_)),
                "{error}"
            );
            assert!(
                error.to_string().contains("layout 'alpha'"),
                "message must name the layout: {error}"
            );
            assert!(
                error.to_string().contains("technology file"),
                "message must name the sidecar: {error}"
            );
            assert!(error.to_string().contains(reason), "{error}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn technology_paths_validate_the_layout_name_like_every_other_path() {
        let root = Path::new("/tmp/project");
        for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
            let expected = LayoutStore::path(root, name).unwrap_err().to_string();
            assert_eq!(
                LayoutStore::technology_path(root, name)
                    .unwrap_err()
                    .to_string(),
                expected,
                "name '{name}'"
            );
            assert_eq!(
                LayoutStore::technology(root, name).unwrap_err().to_string(),
                expected,
                "name '{name}'"
            );
            assert_eq!(
                LayoutStore::set_technology(root, name, Some("tech1"))
                    .unwrap_err()
                    .to_string(),
                expected,
                "name '{name}'"
            );
            assert_eq!(
                LayoutStore::set_technology(root, name, None)
                    .unwrap_err()
                    .to_string(),
                expected,
                "name '{name}'"
            );
        }
        assert_eq!(
            LayoutStore::technology_path(root, "top").unwrap(),
            Path::new("/tmp/project/.icstudio/layouts/top.tech")
        );
    }

    #[test]
    fn set_technology_never_changes_the_revision_or_the_stream() {
        let root = temporary("tech-orthogonal");
        LayoutStore::save(&root, &sample("alpha")).unwrap();
        let gds_before = std::fs::read(LayoutStore::path(&root, "alpha").unwrap()).unwrap();
        let rev_before =
            std::fs::read(LayoutStore::revision_path(&root, "alpha").unwrap()).unwrap();
        let history_before =
            std::fs::read(LayoutStore::history_path(&root, "alpha").unwrap()).unwrap();
        assert_eq!(LayoutStore::revision(&root, "alpha").unwrap(), 1);

        LayoutStore::set_technology(&root, "alpha", Some("tech1")).unwrap();
        LayoutStore::set_technology(&root, "alpha", None).unwrap();
        LayoutStore::set_technology(&root, "alpha", Some("tech2")).unwrap();

        assert_eq!(LayoutStore::revision(&root, "alpha").unwrap(), 1);
        assert_eq!(
            std::fs::read(LayoutStore::path(&root, "alpha").unwrap()).unwrap(),
            gds_before
        );
        assert_eq!(
            std::fs::read(LayoutStore::revision_path(&root, "alpha").unwrap()).unwrap(),
            rev_before
        );
        assert_eq!(
            std::fs::read(LayoutStore::history_path(&root, "alpha").unwrap()).unwrap(),
            history_before
        );
        assert_eq!(LayoutStore::open(&root, "alpha").unwrap().1, 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn list_ignores_technology_sidecars_and_save_at_leaves_them_intact() {
        let root = temporary("tech-list-save");
        let first = sample("alpha");
        assert_eq!(LayoutStore::save_at(&root, 0, &first).unwrap(), 1);
        LayoutStore::save(&root, &sample("beta")).unwrap();
        LayoutStore::set_technology(&root, "alpha", Some("tech1")).unwrap();
        // An orphan sidecar with no layout is ignored too.
        std::fs::write(LayoutStore::root(&root).join("orphan.tech"), "tech1").unwrap();
        assert_eq!(LayoutStore::list(&root).unwrap(), ["alpha", "beta"]);

        let second = with_extra_shape(first.clone(), 10);
        assert_eq!(LayoutStore::save_at(&root, 1, &second).unwrap(), 2);
        assert_eq!(
            LayoutStore::technology(&root, "alpha").unwrap(),
            Some("tech1".to_string())
        );
        assert_eq!(
            std::fs::read(LayoutStore::technology_path(&root, "alpha").unwrap()).unwrap(),
            b"tech1"
        );
        assert_eq!(LayoutStore::open(&root, "alpha").unwrap(), (second, 2));
        assert_eq!(LayoutStore::list(&root).unwrap(), ["alpha", "beta"]);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn recovery_and_history_steps_leave_the_technology_sidecar_alone() {
        let root = temporary("tech-recover");
        let first = sample("alpha");
        assert_eq!(LayoutStore::save_at(&root, 0, &first).unwrap(), 1);
        LayoutStore::set_technology(&root, "alpha", Some("tech1")).unwrap();
        let sidecar = LayoutStore::technology_path(&root, "alpha").unwrap();
        let sidecar_before = std::fs::read(&sidecar).unwrap();

        // A crashed save is replayed by `recover` without touching the sidecar.
        let second = with_extra_shape(first.clone(), 10);
        set_failpoint(Some(Failpoint::AfterJournalReady));
        assert!(matches!(
            LayoutStore::save_at(&root, 1, &second).unwrap_err(),
            LayoutStoreError::InjectedTermination(_)
        ));
        set_failpoint(None);
        LayoutStore::recover(&root).unwrap();
        assert_eq!(
            LayoutStore::open(&root, "alpha").unwrap(),
            (second.clone(), 2)
        );
        assert_eq!(std::fs::read(&sidecar).unwrap(), sidecar_before);
        assert_eq!(
            LayoutStore::technology(&root, "alpha").unwrap(),
            Some("tech1".to_string())
        );

        // Undo and redo likewise never touch it.
        assert_eq!(
            LayoutStore::undo_layout(&root, "alpha", 2).unwrap(),
            (first.clone(), 3)
        );
        assert_eq!(std::fs::read(&sidecar).unwrap(), sidecar_before);
        assert_eq!(
            LayoutStore::redo_layout(&root, "alpha", 3).unwrap(),
            (second, 4)
        );
        assert_eq!(std::fs::read(&sidecar).unwrap(), sidecar_before);
        assert_eq!(
            LayoutStore::technology(&root, "alpha").unwrap(),
            Some("tech1".to_string())
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    // --- Durable history ---------------------------------------------------

    fn with_extra_shape(mut layout: Layout, offset: i64) -> Layout {
        layout
            .cells
            .get_mut("TOP")
            .unwrap()
            .shapes
            .push(LayoutShape {
                layer: 2,
                datatype: 0,
                geometry: Geometry::Rectangle(
                    Rect::new(offset, offset, offset + 10, offset + 10).unwrap(),
                ),
            });
        layout
    }

    #[test]
    fn undo_and_redo_restore_states_with_monotonic_revisions() {
        let root = temporary("history");
        let first = sample("alpha");
        let second = with_extra_shape(first.clone(), 10);
        let third = with_extra_shape(second.clone(), 20);
        assert_eq!(LayoutStore::save_at(&root, 0, &first).unwrap(), 1);
        assert_eq!(LayoutStore::save_at(&root, 1, &second).unwrap(), 2);
        assert_eq!(LayoutStore::save_at(&root, 2, &third).unwrap(), 3);

        let summary = LayoutStore::history_summary(&root, "alpha").unwrap();
        assert!(summary.can_undo);
        assert!(!summary.can_redo);
        assert_eq!(summary.entries, 3);
        assert_eq!(summary.cursor, 2);
        assert_eq!(summary.current_operation.as_deref(), Some("save"));

        // Undo restores old content at a NEW revision: revisions only grow.
        assert_eq!(LayoutStore::undo(&root, 3).unwrap(), (second.clone(), 4));
        assert!(
            LayoutStore::history_summary(&root, "alpha")
                .unwrap()
                .can_redo
        );
        assert_eq!(LayoutStore::undo(&root, 4).unwrap(), (first.clone(), 5));
        assert!(matches!(
            LayoutStore::undo(&root, 5).unwrap_err(),
            LayoutStoreError::NothingToUndo(_)
        ));
        // Redo walks forward again.
        assert_eq!(LayoutStore::redo(&root, 5).unwrap(), (second.clone(), 6));
        assert_eq!(LayoutStore::redo(&root, 6).unwrap(), (third.clone(), 7));
        assert!(matches!(
            LayoutStore::redo(&root, 7).unwrap_err(),
            LayoutStoreError::NothingToRedo(_)
        ));

        // A fresh edit after an undo drops the redo tail.
        assert_eq!(LayoutStore::undo(&root, 7).unwrap(), (second.clone(), 8));
        let fourth = with_extra_shape(second.clone(), 30);
        assert_eq!(LayoutStore::save_at(&root, 8, &fourth).unwrap(), 9);
        assert!(matches!(
            LayoutStore::redo(&root, 9).unwrap_err(),
            LayoutStoreError::NothingToRedo(_)
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn undo_and_redo_are_revision_checked() {
        let root = temporary("history-checked");
        let first = sample("alpha");
        let second = with_extra_shape(first.clone(), 10);
        assert_eq!(LayoutStore::save_at(&root, 0, &first).unwrap(), 1);
        assert_eq!(LayoutStore::save_at(&root, 1, &second).unwrap(), 2);

        let error = LayoutStore::undo_layout(&root, "alpha", 1).unwrap_err();
        assert_eq!(
            error.to_string(),
            "revision conflict: expected 1, current 2"
        );
        // The rejected step changed nothing.
        assert_eq!(LayoutStore::open(&root, "alpha").unwrap(), (second, 2));

        // A revision no layout has cannot be resolved.
        assert!(matches!(
            LayoutStore::undo(&root, 99).unwrap_err(),
            LayoutStoreError::NoLayoutAtRevision(99)
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn history_is_bounded_to_the_most_recent_states() {
        let mut history = LayoutHistory::default();
        for revision in 1..=MAX_HISTORY_ENTRIES as u64 + 6 {
            history.push_commit(revision, "edit", vec![revision as u8]);
        }
        assert_eq!(history.entries.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(history.cursor, MAX_HISTORY_ENTRIES - 1);
        assert_eq!(
            history.undo_target().unwrap().revision,
            MAX_HISTORY_ENTRIES as u64 + 5
        );
        // The oldest entries were dropped: only the last 64 revisions remain.
        assert_eq!(history.entries.first().unwrap().revision, 7);
        assert_eq!(LayoutHistory::decode(&history.encode()).unwrap(), history);
    }

    #[test]
    fn a_corrupt_history_digest_is_rejected_before_restoring() {
        let root = temporary("history-corrupt");
        let first = sample("alpha");
        assert_eq!(LayoutStore::save_at(&root, 0, &first).unwrap(), 1);
        assert_eq!(
            LayoutStore::save_at(&root, 1, &with_extra_shape(first, 10)).unwrap(),
            2
        );
        let path = LayoutStore::history_path(&root, "alpha").unwrap();
        let text = std::fs::read(&path).unwrap();
        let digest = state_digest(&write_gds(&sample("alpha")).unwrap());
        let position = text
            .windows(digest.len())
            .position(|window| window == digest.as_bytes())
            .expect("baseline digest is stored");
        let mut corrupted = text.clone();
        corrupted[position] = b'0';
        if corrupted[position] == digest.as_bytes()[0] {
            corrupted[position] = b'1';
        }
        std::fs::write(&path, corrupted).unwrap();
        let error = LayoutStore::undo(&root, 2).unwrap_err();
        assert!(error.to_string().contains("digest mismatch"), "{error}");
        std::fs::remove_dir_all(root).unwrap();
    }

    // --- Journal and crash recovery ---------------------------------------

    #[test]
    fn a_crashed_save_is_replayed_by_recover() {
        for point in [Failpoint::AfterJournalReady, Failpoint::AfterSnapshot] {
            let root = temporary("journal-replay");
            let first = sample("alpha");
            assert_eq!(LayoutStore::save_at(&root, 0, &first).unwrap(), 1);
            let second = with_extra_shape(first.clone(), 10);
            set_failpoint(Some(point));
            let error = LayoutStore::save_at(&root, 1, &second).unwrap_err();
            assert!(
                matches!(error, LayoutStoreError::InjectedTermination(_)),
                "{error}"
            );
            set_failpoint(None);
            // The revision sidecar is still the old one: recovery is required.
            assert_eq!(LayoutStore::revision(&root, "alpha").unwrap(), 1);
            LayoutStore::recover(&root).unwrap();
            assert_eq!(
                LayoutStore::open(&root, "alpha").unwrap(),
                (second.clone(), 2)
            );
            // Recovery retired the journal: a second pass changes nothing.
            LayoutStore::recover(&root).unwrap();
            assert_eq!(LayoutStore::open(&root, "alpha").unwrap(), (second, 2));
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn recovery_discards_a_journal_at_or_below_the_stored_revision() {
        let root = temporary("journal-stale");
        let first = sample("alpha");
        assert_eq!(LayoutStore::save_at(&root, 0, &first).unwrap(), 1);
        let pending = with_extra_shape(first.clone(), 10);
        set_failpoint(Some(Failpoint::AfterSnapshot));
        assert!(LayoutStore::save_at(&root, 1, &pending).is_err());
        set_failpoint(None);

        // Another writer completes revision 2 with different content behind
        // the crashed writer's back (bypassing the store on purpose).
        let winner = with_extra_shape(first, 90);
        std::fs::write(
            LayoutStore::path(&root, "alpha").unwrap(),
            write_gds(&winner).unwrap(),
        )
        .unwrap();
        std::fs::write(LayoutStore::revision_path(&root, "alpha").unwrap(), b"2").unwrap();

        LayoutStore::recover(&root).unwrap();
        // The stale journal was not replayed over the newer revision...
        assert_eq!(
            LayoutStore::open(&root, "alpha").unwrap(),
            (winner.clone(), 2)
        );
        // ...and the stale history was reconciled, not trusted.
        assert!(matches!(
            LayoutStore::undo(&root, 2).unwrap_err(),
            LayoutStoreError::NothingToUndo(_)
        ));
        assert_eq!(LayoutStore::open(&root, "alpha").unwrap(), (winner, 2));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_crashed_undo_is_replayed_by_recover() {
        let root = temporary("undo-journal");
        let first = sample("alpha");
        let second = with_extra_shape(first.clone(), 10);
        assert_eq!(LayoutStore::save_at(&root, 0, &first).unwrap(), 1);
        assert_eq!(LayoutStore::save_at(&root, 1, &second).unwrap(), 2);

        set_failpoint(Some(Failpoint::AfterJournalReady));
        let error = LayoutStore::undo(&root, 2).unwrap_err();
        assert!(matches!(error, LayoutStoreError::InjectedTermination(_)));
        set_failpoint(None);
        // Nothing was restored yet.
        assert_eq!(
            LayoutStore::open(&root, "alpha").unwrap(),
            (second.clone(), 2)
        );
        LayoutStore::recover(&root).unwrap();
        // Recovery restores the previous state at a new revision.
        assert_eq!(
            LayoutStore::open(&root, "alpha").unwrap(),
            (first.clone(), 3)
        );
        assert_eq!(
            LayoutStore::history_summary(&root, "alpha").unwrap().cursor,
            0
        );
        // Redo remains available after the recovered undo.
        assert_eq!(LayoutStore::redo(&root, 3).unwrap(), (second, 4));
        std::fs::remove_dir_all(root).unwrap();
    }

    // --- Randomized proof --------------------------------------------------

    /// Deterministic xorshift64* PRNG; no external dependency.
    struct Rng(u64);

    impl Rng {
        fn new(seed: u64) -> Self {
            Rng(if seed == 0 {
                0x9e37_79b9_7f4a_7c15
            } else {
                seed
            })
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        fn below(&mut self, bound: u64) -> u64 {
            self.next_u64() % bound
        }
    }

    fn add_random_shape(rng: &mut Rng, layout: &mut Layout) {
        let x = rng.below(400) as i64;
        let y = rng.below(400) as i64;
        let width = 1 + rng.below(50) as i64;
        let height = 1 + rng.below(50) as i64;
        let layer = rng.below(4) as u16;
        layout
            .cells
            .get_mut("TOP")
            .unwrap()
            .shapes
            .push(LayoutShape {
                layer,
                datatype: 0,
                geometry: Geometry::Rectangle(Rect::new(x, y, x + width, y + height).unwrap()),
            });
    }

    /// One random add/remove/move edit, bounded to 12 shapes in `TOP`.
    fn random_edit(rng: &mut Rng, layout: &mut Layout) -> String {
        let count = layout.cells["TOP"].shapes.len();
        let roll = rng.below(3);
        if count == 0 || (roll == 0 && count < 12) {
            add_random_shape(rng, layout);
            return "add".to_string();
        }
        if roll <= 1 {
            let index = rng.below(count as u64) as usize;
            layout.cells.get_mut("TOP").unwrap().shapes.remove(index);
            return format!("remove {index}");
        }
        let index = rng.below(count as u64) as usize;
        let dx = rng.below(21) as i64 - 10;
        let dy = rng.below(21) as i64 - 10;
        if let Geometry::Rectangle(rect) =
            &mut layout.cells.get_mut("TOP").unwrap().shapes[index].geometry
        {
            rect.min_x += dx;
            rect.max_x += dx;
            rect.min_y += dy;
            rect.max_y += dy;
        }
        format!("move {index} by ({dx},{dy})")
    }

    #[test]
    fn randomized_edits_with_crash_injection_recover_the_journaled_commit() {
        let root = temporary("randomized");
        let mut rng = Rng::new(0x5eed_1234);
        let mut layout = sample("alpha");
        let mut revision = LayoutStore::save_at(&root, 0, &layout).unwrap();
        assert_eq!(revision, 1);

        for step in 0..200 {
            let description = random_edit(&mut rng, &mut layout);
            if rng.below(7) == 0 {
                let point = if rng.below(2) == 0 {
                    Failpoint::AfterJournalReady
                } else {
                    Failpoint::AfterSnapshot
                };
                set_failpoint(Some(point));
            }
            let previous = revision;
            match LayoutStore::save_at(&root, revision, &layout) {
                Ok(next) => revision = next,
                Err(LayoutStoreError::InjectedTermination(_)) => {
                    // The journal was durable before the crash point, so
                    // recovery completes this commit: it is the last commit
                    // acknowledged by the write-ahead log.
                    LayoutStore::recover(&root).unwrap();
                    let (recovered, recovered_revision) =
                        LayoutStore::open(&root, "alpha").unwrap();
                    assert_eq!(
                        recovered, layout,
                        "step {step} ({description}): recovery must complete the journaled commit"
                    );
                    assert!(
                        recovered_revision > previous,
                        "step {step}: revision went backwards ({previous} -> {recovered_revision})"
                    );
                    revision = recovered_revision;
                }
                Err(error) => panic!("step {step}: unexpected save error: {error}"),
            }
            // Every acknowledged state is durable and revisions are monotonic.
            let (stored, stored_revision) = LayoutStore::open(&root, "alpha").unwrap();
            assert_eq!(stored, layout, "step {step} ({description})");
            assert!(stored_revision >= previous);
            assert_eq!(stored_revision, revision);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn randomized_undo_redo_matches_the_expected_stack() {
        let root = temporary("undo-redo");
        let mut rng = Rng::new(0xA11CE);
        let mut states = vec![sample("beta")];
        let mut revision = LayoutStore::save_at(&root, 0, &states[0]).unwrap();
        for _ in 0..20 {
            let mut next = states.last().unwrap().clone();
            random_edit(&mut rng, &mut next);
            revision = LayoutStore::save_at(&root, revision, &next).unwrap();
            states.push(next);
        }

        let mut cursor = states.len() - 1;
        for step in 0..50 {
            let can_undo = cursor > 0;
            let can_redo = cursor + 1 < states.len();
            let undo = can_undo && (!can_redo || rng.below(2) == 0);
            if undo {
                let (layout, next) = LayoutStore::undo_layout(&root, "beta", revision).unwrap();
                cursor -= 1;
                assert_eq!(layout, states[cursor], "step {step}: undo");
                assert!(next > revision);
                revision = next;
            } else if can_redo {
                let (layout, next) = LayoutStore::redo_layout(&root, "beta", revision).unwrap();
                cursor += 1;
                assert_eq!(layout, states[cursor], "step {step}: redo");
                assert!(next > revision);
                revision = next;
            } else {
                let error = LayoutStore::undo_layout(&root, "beta", revision).unwrap_err();
                assert!(matches!(error, LayoutStoreError::NothingToUndo(_)));
            }
            assert_eq!(
                LayoutStore::open(&root, "beta").unwrap(),
                (states[cursor].clone(), revision)
            );
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
