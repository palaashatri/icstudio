//! Revision-checked transactions + write-ahead snapshot journal.
//!
//! Rust port of `dev.icstudio.command` (`ProjectCommand`, `AddLibrary`, `AddCell`,
//! `AddView`, `CommandBus`, `Journal`, `TransactionalProjectService`, `CommitFailpoint`)
//! per ADR-0002, matching `schemas/project-v1.txt` persistence protocol.
//! Manager operations additionally publish a companion manager-journal
//! intent record (`revision-<20-digit>.mgrready`, see [`ManagerIntent`])
//! carrying the post-commit registry after-images, so crash recovery
//! rolls library/cell/view manager operations forward (or aborts the
//! intent) deterministically from journal state alone. The companion
//! file is additive: snapshot `.ready` records keep their existing
//! format, and readers that only know `.ready`/`.tmp` ignore it.
//! No `unsafe`. Conformance-first vs Java + `oracle`.

use std::io;
use std::path::{Path, PathBuf};

use icstudio_project::{
    LibraryTechnologies, LibraryTechnologiesError, Project, ProjectDiff, ProjectError,
    ProjectStore, Revision, STATE_DIRECTORY, ViewLinks, ViewLinksError,
};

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

/// Library/cell/view manager operation: a copy, rename, or delete of
/// one library, one cell, or one view.
///
/// [`ManagerOperation::apply`] delegates to the landed S0 model
/// operations (`Project::with_library_copied`,
/// `Project::with_library_renamed`, `Project::with_library_removed`,
/// their cell analogues, and the view analogues
/// `Project::with_view_copied` / `Project::with_view_renamed` /
/// `Project::with_view_removed`) and, like those operations, does
/// *not* change the revision: revision increment happens exactly
/// once in the commit paths ([`CommandBus::apply`] for the plain
/// command bus,
/// [`TransactionalProjectService::commit_manager_operation`] for the
/// registry-aware manager path).
///
/// View-level operations touch the view-links registry only. The
/// library-technology registry is keyed by library/cell, so a view
/// rename/delete/copy does not affect any of its entries and is not
/// re-saved for view operations (see
/// [`TransactionalProjectService::commit_manager_operation`]).
///
/// The same type also implements [`ProjectCommand`], so it can ride
/// the plain [`TransactionalProjectService::commit`] bus for a
/// snapshot-only change. That plain path performs *no* registry
/// fix-ups; use `commit_manager_operation` whenever the view-links
/// and library-technology registries must follow the operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerOperation {
    /// Copy a library under a new name, re-deriving every id below it.
    CopyLibrary { source: String, new_name: String },
    /// Rename a library, keeping its id and every id below it.
    RenameLibrary { old_name: String, new_name: String },
    /// Delete a library; `cascade` removes a non-empty library.
    DeleteLibrary { name: String, cascade: bool },
    /// Copy a cell to another (or the same) library under a new name,
    /// re-deriving the cell and view ids.
    CopyCell {
        source_library: String,
        source_cell: String,
        dest_library: String,
        dest_cell: String,
    },
    /// Rename a cell, keeping its id and every view id below it.
    RenameCell {
        library: String,
        old_name: String,
        new_name: String,
    },
    /// Delete a cell; `cascade` removes a cell that has views.
    DeleteCell {
        library: String,
        cell_name: String,
        cascade: bool,
    },
    /// Rename a view, keeping its id and kind.
    RenameView {
        library: String,
        cell: String,
        old_name: String,
        new_name: String,
    },
    /// Delete a view.
    DeleteView {
        library: String,
        cell: String,
        name: String,
    },
    /// Copy a view to another (or the same) cell under a new name,
    /// re-deriving the view id and preserving its kind.
    CopyView {
        source_library: String,
        source_cell: String,
        source_view: String,
        dest_library: String,
        dest_cell: String,
        dest_view: String,
    },
}

impl ManagerOperation {
    /// Applies this operation to `project` via the S0 model operation
    /// it names. The revision is left unchanged (see the type docs);
    /// commit paths bump it exactly once.
    pub fn apply(&self, project: &Project) -> Result<Project, ProjectError> {
        apply_manager_operation(self, project)
    }

    /// Applies the corresponding [`ViewLinks`] fix-up verb to `links`
    /// at every rung: library (`copy_library` / `rename_library` /
    /// `drop_library`), cell (`copy_cell` / `rename_cell` /
    /// `drop_cell`), and view (`copy_view` / `rename_view` /
    /// `drop_view`). Copy duplicates the same stored-artifact
    /// targets, rename rekeys, delete drops. The S0 verbs check
    /// destination collisions before mutating, so a collision errors
    /// with the map unchanged; they are also idempotent (no source
    /// entry, or a copy onto an identical destination, returns `0`
    /// and leaves the map unchanged).
    fn apply_view_links_fixup(&self, links: &mut ViewLinks) -> Result<(), ViewLinksError> {
        match self {
            ManagerOperation::CopyLibrary { source, new_name } => {
                links.copy_library(source, new_name)?;
            }
            ManagerOperation::RenameLibrary { old_name, new_name } => {
                links.rename_library(old_name, new_name)?;
            }
            ManagerOperation::DeleteLibrary { name, .. } => {
                links.drop_library(name)?;
            }
            ManagerOperation::CopyCell {
                source_library,
                source_cell,
                dest_library,
                dest_cell,
            } => {
                links.copy_cell(source_library, source_cell, dest_library, dest_cell)?;
            }
            ManagerOperation::RenameCell {
                library,
                old_name,
                new_name,
            } => {
                links.rename_cell(library, old_name, new_name)?;
            }
            ManagerOperation::DeleteCell {
                library, cell_name, ..
            } => {
                links.drop_cell(library, cell_name)?;
            }
            ManagerOperation::RenameView {
                library,
                cell,
                old_name,
                new_name,
            } => {
                links.rename_view(library, cell, old_name, new_name)?;
            }
            ManagerOperation::DeleteView {
                library,
                cell,
                name,
            } => {
                links.drop_view(library, cell, name)?;
            }
            ManagerOperation::CopyView {
                source_library,
                source_cell,
                source_view,
                dest_library,
                dest_cell,
                dest_view,
            } => {
                links.copy_view(
                    source_library,
                    source_cell,
                    source_view,
                    dest_library,
                    dest_cell,
                    dest_view,
                )?;
            }
        }
        Ok(())
    }

    /// Applies the corresponding [`LibraryTechnologies`] fix-up verb
    /// to `registry`. Library operations act on the library rung
    /// (`cell == None`); cell operations act on the per-cell rung
    /// (`cell == Some(..)`) via `rename_cell` / `drop_cell` /
    /// `copy_cell`. Like the library verbs, the cell verbs check
    /// destination collisions before mutating and are idempotent:
    /// a rename/drop with no source entry and a copy onto an
    /// identical destination return `0` and leave the registry
    /// unchanged (so the commit path does not re-save it).
    ///
    /// View operations are a deliberate no-op here: the registry is
    /// keyed by library/cell, so renaming, deleting, or copying a
    /// view does not affect any entry. The clone therefore always
    /// equals the loaded registry for a view operation and the
    /// commit path does not re-save the file.
    fn apply_library_technologies_fixup(
        &self,
        registry: &mut LibraryTechnologies,
    ) -> Result<(), LibraryTechnologiesError> {
        match self {
            ManagerOperation::CopyLibrary { source, new_name } => {
                registry.copy_library(source, new_name)?;
            }
            ManagerOperation::RenameLibrary { old_name, new_name } => {
                registry.rename_library(old_name, new_name)?;
            }
            ManagerOperation::DeleteLibrary { name, .. } => {
                registry.drop_library(name)?;
            }
            ManagerOperation::CopyCell {
                source_library,
                source_cell,
                dest_library,
                dest_cell,
            } => {
                registry.copy_cell(source_library, source_cell, dest_library, dest_cell)?;
            }
            ManagerOperation::RenameCell {
                library,
                old_name,
                new_name,
            } => {
                registry.rename_cell(library, old_name, new_name)?;
            }
            ManagerOperation::DeleteCell {
                library, cell_name, ..
            } => {
                registry.drop_cell(library, cell_name)?;
            }
            // View operations do not affect the library/cell-keyed
            // technology registry (see the method docs): no entry
            // moves, is dropped, or is duplicated, so the registry
            // is never re-saved for a view operation.
            ManagerOperation::RenameView { .. }
            | ManagerOperation::DeleteView { .. }
            | ManagerOperation::CopyView { .. } => {}
        }
        Ok(())
    }
}

impl ProjectCommand for ManagerOperation {
    fn apply(&self, project: &Project) -> Result<Project, ProjectError> {
        apply_manager_operation(self, project)
    }
}

fn apply_manager_operation(
    operation: &ManagerOperation,
    project: &Project,
) -> Result<Project, ProjectError> {
    match operation {
        ManagerOperation::CopyLibrary { source, new_name } => {
            project.with_library_copied(source, new_name.clone())
        }
        ManagerOperation::RenameLibrary { old_name, new_name } => {
            project.with_library_renamed(old_name, new_name.clone())
        }
        ManagerOperation::DeleteLibrary { name, cascade } => {
            project.with_library_removed(name, *cascade)
        }
        ManagerOperation::CopyCell {
            source_library,
            source_cell,
            dest_library,
            dest_cell,
        } => project.with_cell_copied(source_library, source_cell, dest_library, dest_cell.clone()),
        ManagerOperation::RenameCell {
            library,
            old_name,
            new_name,
        } => project.with_cell_renamed(library, old_name, new_name.clone()),
        ManagerOperation::DeleteCell {
            library,
            cell_name,
            cascade,
        } => project.with_cell_removed(library, cell_name, *cascade),
        ManagerOperation::RenameView {
            library,
            cell,
            old_name,
            new_name,
        } => project.with_view_renamed(library, cell, old_name, new_name.clone()),
        ManagerOperation::DeleteView {
            library,
            cell,
            name,
        } => project.with_view_removed(library, cell, name),
        ManagerOperation::CopyView {
            source_library,
            source_cell,
            source_view,
            dest_library,
            dest_cell,
            dest_view,
        } => project.with_view_copied(
            source_library,
            source_cell,
            source_view,
            dest_library,
            dest_cell,
            dest_view.clone(),
        ),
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
///
/// `AfterJournalReady` is honoured by both commit paths. The
/// remaining variants are honoured by
/// [`TransactionalProjectService::commit_manager_operation_with_failpoint`]
/// only, at the manager-commit write boundaries between the manager
/// intent publication and the journal retirement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CommitFailpoint {
    #[default]
    None,
    /// `AFTER_JOURNAL_READY`: after the snapshot journal record is
    /// published (`.ready` renamed into place), before the snapshot
    /// file is saved.
    AfterJournalReady,
    /// Manager path only: after the manager intent record is
    /// published (`.mgrready` renamed into place), before the
    /// snapshot journal record is published. Recovery aborts the
    /// intent (the snapshot never committed), so the operation is
    /// fully absent after recovery.
    AfterManagerIntentReady,
    /// Manager path only: after the snapshot file has been saved,
    /// before any registry fix-up is persisted. Recovery rolls the
    /// registries forward from the intent record.
    AfterSnapshotSave,
    /// Manager path only: after the view-links registry save has
    /// been attempted, before the library-technology save. Recovery
    /// rolls both registries forward from the intent record.
    AfterViewLinksSave,
    /// Manager path only: after the library-technology registry
    /// save has been attempted, before the journal records are
    /// retired. Recovery re-applies the intent after-images
    /// (idempotent) and retires the records.
    AfterLibraryTechnologiesSave,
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

    /// Publishes a manager intent record: write+fsync
    /// `revision-NNNN.mgrready.tmp`, atomic rename to
    /// `revision-NNNN.mgrready`. The intent is the commit record for
    /// the registry after-images of one manager operation; it is
    /// published before the snapshot journal record so recovery can
    /// order roll-forward against snapshot state (see
    /// [`Journal::recover`]).
    pub fn publish_manager_intent(&self, intent: &ManagerIntent) -> io::Result<PathBuf> {
        let stem = format!("revision-{}", padded_revision(intent.revision));
        let directory = journal_path(&self.root);
        let temporary = directory.join(format!("{stem}.mgrready.tmp"));
        let ready = directory.join(format!("{stem}.mgrready"));

        write_synced(&temporary, &intent.encode())?;
        replace_atomic(&temporary, &ready)?;
        Ok(ready)
    }

    /// Retires a manager intent record (missing file is success,
    /// mirroring [`Journal::retire`]).
    pub fn retire_manager_intent(&self, revision: Revision) -> io::Result<()> {
        match std::fs::remove_file(self.manager_intent_path(revision)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// `Journal.recover`. Removes incomplete `.tmp`; replays `.ready`
    /// newer than snapshot; rolls manager intents forward or aborts
    /// them; removes the journal records it consumed.
    ///
    /// Runs under the same commit lock as [`TransactionalProjectService::commit`],
    /// so recovery never races an in-flight commit.
    ///
    /// Manager intents (`.mgrready`, see [`ManagerIntent`]) are
    /// replayed in revision order after the snapshot replay:
    ///
    /// * an intent whose revision is *newer* than the snapshot after
    ///   replay is aborted (removed without touching the registries):
    ///   the manager writer publishes the intent before the snapshot
    ///   journal record, so this is exactly a crash between intent
    ///   publication and snapshot commitment, and the registries on
    ///   disk are still the pre-operation ones;
    /// * an intent whose revision is not newer than the snapshot is
    ///   rolled forward by saving its registry after-images
    ///   (complete file contents, saved atomically), then removed.
    ///   Re-applying the same after-images is idempotent, so a crash
    ///   during recovery itself simply replays again next time.
    ///
    /// If a registry save fails during roll-forward (for example an
    /// obstructed temp path), that intent is *deferred*: it stays on
    /// disk, the snapshot remains authoritative, and `recover`
    /// still succeeds. The next recovery attempt — on open, or the
    /// recovery gate at the start of
    /// [`TransactionalProjectService::commit_manager_operation`] —
    /// retries it; manager commits refuse to proceed while an
    /// intent is deferred, and direct registry saves
    /// ([`ViewLinks::save`] / [`LibraryTechnologies::save`] in
    /// `icstudio-project`) likewise refuse named (citing the
    /// pending revision, destination untouched) while any intent
    /// is pending, so a direct write can never be overwritten by
    /// the deferred intent's later roll-forward. An undecodable intent file (impossible
    /// from a synced atomic publish; only external corruption) is
    /// removed without applying it, mirroring the existing handling
    /// of undecodable `.ready` records.
    pub fn recover(root: &Path) -> io::Result<()> {
        let normalized = normalize_abs(root);
        let directory = journal_path(&normalized);
        std::fs::create_dir_all(&directory)?;
        let _lock = project_commit_lock(&normalized).map_err(|error| match error {
            CommandError::Io(io_error) => io_error,
            other => io::Error::new(io::ErrorKind::InvalidData, other.to_string()),
        })?;
        recover_locked(&normalized)?;
        Ok(())
    }

    fn ready_path(&self, revision: Revision) -> PathBuf {
        journal_path(&self.root).join(format!("revision-{}.ready", padded_revision(revision)))
    }

    fn manager_intent_path(&self, revision: Revision) -> PathBuf {
        journal_path(&self.root).join(format!("revision-{}.mgrready", padded_revision(revision)))
    }
}

/// Companion write-ahead record for one manager operation: the
/// complete post-operation contents of each registry the operation
/// changed (`view-links.json`, `library-technology.json`), plus the
/// revision the operation commits at.
///
/// Published as `.icstudio/journal/revision-<20-digit>.mgrready`
/// (write+fsync temp, atomic rename) *before* the snapshot journal
/// record of the same revision, and retired only after both the
/// snapshot and the registries are durable. Recovery
/// ([`Journal::recover`]) therefore decides from journal state
/// alone: intent revision newer than the recovered snapshot means
/// the snapshot never committed, so the intent is aborted and the
/// operation is fully absent; otherwise the after-images are saved
/// (idempotently) and the operation is fully applied. A field is
/// `None` when the operation did not change that registry; the
/// record is only published when at least one field is `Some`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagerIntent {
    /// Revision the manager operation commits at (also the
    /// snapshot journal record's revision).
    pub revision: Revision,
    /// Complete new contents of `view-links.json`
    /// ([`ViewLinks::to_json`]), or `None` if unchanged.
    pub view_links: Option<String>,
    /// Complete new contents of `library-technology.json`
    /// ([`LibraryTechnologies::to_json`]), or `None` if unchanged.
    pub library_technologies: Option<String>,
}

impl ManagerIntent {
    /// Deterministic text encoding (LF lines; registry JSON payloads
    /// are byte-length-prefixed so embedded newlines are safe):
    ///
    /// ```text
    /// ICSTUDIO_MANAGER_JOURNAL\t1
    /// revision\t<revision decimal>
    /// view-links\t<0|1>
    /// library-technologies\t<0|1>
    /// view-links-bytes\t<n>      (only when present; then n bytes + LF)
    /// library-technologies-bytes\t<n> (only when present; then n bytes + LF)
    /// ```
    pub fn encode(&self) -> String {
        let mut out = String::from("ICSTUDIO_MANAGER_JOURNAL\t1\n");
        out.push_str(&format!(
            "revision\t{}\n",
            self.revision.to_unsigned_string()
        ));
        out.push_str(&format!(
            "view-links\t{}\n",
            usize::from(self.view_links.is_some())
        ));
        out.push_str(&format!(
            "library-technologies\t{}\n",
            usize::from(self.library_technologies.is_some())
        ));
        if let Some(text) = &self.view_links {
            out.push_str(&format!("view-links-bytes\t{}\n", text.len()));
            out.push_str(text);
            out.push('\n');
        }
        if let Some(text) = &self.library_technologies {
            out.push_str(&format!("library-technologies-bytes\t{}\n", text.len()));
            out.push_str(text);
            out.push('\n');
        }
        out
    }

    /// Strict inverse of [`ManagerIntent::encode`]: exact magic,
    /// fields in order, byte lengths must match the payloads, and
    /// no trailing bytes beyond the final LF.
    pub fn decode(text: &str) -> Result<Self, String> {
        let bytes = text.as_bytes();
        let mut cursor = 0usize;
        let line = |cursor: &mut usize| -> Result<String, String> {
            let end = bytes[*cursor..]
                .iter()
                .position(|b| *b == b'\n')
                .map(|offset| *cursor + offset)
                .ok_or_else(|| "manager journal: unterminated line".to_string())?;
            let line = std::str::from_utf8(&bytes[*cursor..end])
                .map_err(|_| "manager journal: invalid UTF-8".to_string())?
                .to_string();
            *cursor = end + 1;
            Ok(line)
        };
        if line(&mut cursor)? != "ICSTUDIO_MANAGER_JOURNAL\t1" {
            return Err("manager journal: unsupported header".to_string());
        }
        let revision_field = line(&mut cursor)?;
        let revision = revision_field
            .strip_prefix("revision\t")
            .ok_or_else(|| "manager journal: missing revision field".to_string())?;
        let revision = Revision::parse_unsigned(revision)
            .map_err(|error| format!("manager journal: {error}"))?;
        let flag = |name: &str, cursor: &mut usize| -> Result<bool, String> {
            let text = line(cursor)?;
            match text.strip_prefix(&format!("{name}\t")) {
                Some("0") => Ok(false),
                Some("1") => Ok(true),
                _ => Err(format!("manager journal: invalid '{name}' field")),
            }
        };
        let has_view_links = flag("view-links", &mut cursor)?;
        let has_library_technologies = flag("library-technologies", &mut cursor)?;
        let payload = |name: &str, cursor: &mut usize| -> Result<Option<String>, String> {
            let header = line(cursor)?;
            let length: usize = header
                .strip_prefix(&format!("{name}-bytes\t"))
                .ok_or_else(|| format!("manager journal: missing '{name}' payload"))?
                .parse()
                .map_err(|_| format!("manager journal: invalid '{name}' length"))?;
            let end = cursor
                .checked_add(length)
                .filter(|end| *end < bytes.len() && bytes[*end] == b'\n')
                .ok_or_else(|| format!("manager journal: truncated '{name}' payload"))?;
            let payload = std::str::from_utf8(&bytes[*cursor..end])
                .map_err(|_| format!("manager journal: invalid '{name}' payload"))?
                .to_string();
            *cursor = end + 1;
            Ok(Some(payload))
        };
        let view_links = if has_view_links {
            payload("view-links", &mut cursor)?
        } else {
            None
        };
        let library_technologies = if has_library_technologies {
            payload("library-technologies", &mut cursor)?
        } else {
            None
        };
        if cursor != bytes.len() {
            return Err("manager journal: trailing bytes".to_string());
        }
        Ok(ManagerIntent {
            revision,
            view_links,
            library_technologies,
        })
    }
}

/// Journal recovery with the commit lock already held (by
/// [`Journal::recover`] or a commit path). Returns `true` when at
/// least one manager intent could not be applied and was deferred
/// (left on disk for a later attempt); see [`Journal::recover`] for
/// the full semantics.
fn recover_locked(root: &Path) -> io::Result<bool> {
    let directory = journal_path(root);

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
        let mut store = ProjectStore::open(root).map_err(project_store_io)?;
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

    // Manager intents, in revision order.
    let mut intents: Vec<(Revision, PathBuf, ManagerIntent)> = Vec::new();
    for entry in list_dir(&directory)? {
        if entry.extension().is_some_and(|e| e == "mgrready") {
            let text = std::fs::read_to_string(&entry)?;
            match ManagerIntent::decode(&text) {
                Ok(intent) => intents.push((intent.revision, entry, intent)),
                // Undecodable intent: remove without applying,
                // mirroring undecodable `.ready` handling above.
                Err(_) => {
                    let _ = std::fs::remove_file(entry);
                }
            }
        }
    }
    if intents.is_empty() {
        return Ok(false);
    }
    intents.sort_by_key(|(revision, _, _)| *revision);

    let store = ProjectStore::open(root).map_err(project_store_io)?;
    let snapshot_revision = store.project().revision;
    let mut deferred = false;
    for (revision, path, intent) in intents {
        if revision > snapshot_revision {
            // The snapshot journal never published (or never
            // saved) this revision: the writer crashed between
            // intent publication and snapshot commitment, before
            // any registry save. Abort the intent; the operation
            // is fully absent.
            let _ = std::fs::remove_file(path);
            continue;
        }
        let view_links = intent
            .view_links
            .as_deref()
            .map(ViewLinks::from_json)
            .transpose()
            .ok()
            .flatten();
        let library_technologies = intent
            .library_technologies
            .as_deref()
            .map(LibraryTechnologies::from_json)
            .transpose()
            .ok()
            .flatten();
        let corrupt = (intent.view_links.is_some() && view_links.is_none())
            || (intent.library_technologies.is_some() && library_technologies.is_none());
        if corrupt {
            let _ = std::fs::remove_file(path);
            continue;
        }
        // Roll-forward is the journal-owned save: this intent is
        // exactly what is being applied, so the direct-writer
        // pending-intent gate in `save`/`save_to` must not refuse
        // it (`save_journaled_to` bypasses that check; callers here
        // hold the commit lock).
        let mut apply_failed = false;
        if let Some(links) = &view_links
            && links.save_journaled_to(root).is_err()
        {
            apply_failed = true;
        }
        if let Some(registry) = &library_technologies
            && registry.save_journaled_to(root).is_err()
        {
            apply_failed = true;
        }
        if apply_failed {
            // Defer: keep the intent for the next recovery attempt.
            deferred = true;
            continue;
        }
        let _ = std::fs::remove_file(path);
    }
    Ok(deferred)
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
    ///
    /// The revision check, command application, journal publication, and
    /// snapshot replacement run under an exclusive commit lock, so two
    /// concurrent writers cannot both commit from the same base revision: the
    /// second one observes the first one's revision and fails with a
    /// [`CommandError::RevisionConflict`] carrying the semantic
    /// [`ProjectDiff`] between its expected base and the current state.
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

        // Fail with the store's diagnostic before creating a lock file when
        // there is no project at all.
        ProjectStore::open(&self.root).map_err(CommandError::Store)?;
        let _lock = project_commit_lock(&self.root)?;

        // Re-read under the lock: another writer may have advanced the
        // authoritative snapshot since this service was opened.
        let mut store = ProjectStore::open(&self.root).map_err(CommandError::Store)?;
        let current = store.project().clone();
        if expected_revision != current.revision {
            return Err(CommandError::RevisionConflict {
                expected: expected_revision.to_unsigned_string(),
                current: current.revision.to_unsigned_string(),
                diff: Box::new(ProjectDiff::between(
                    &self.project.snapshot(),
                    &current.snapshot(),
                )),
            });
        }

        let next = CommandBus::apply(&current, commands)?;

        self.journal.publish(&next).map_err(CommandError::Io)?;

        if failpoint == CommitFailpoint::AfterJournalReady {
            return Err(CommandError::InjectedTermination);
        }

        // persist snapshot
        store.save(next.clone()).map_err(CommandError::Store)?;
        self.journal
            .retire(next.revision)
            .map_err(CommandError::Io)?;
        self.project = next.clone();
        Ok(next.revision)
    }

    /// `TransactionalProjectService.commitManagerOperation`.
    ///
    /// Applies one [`ManagerOperation`] and keeps the registries in
    /// step with the snapshot: `view-links.json` ([`ViewLinks`]
    /// fix-ups for every operation at every rung — library, cell,
    /// and view alike) and `library-technology.json`
    /// ([`LibraryTechnologies`] fix-ups for library and cell
    /// operations: library operations move/copy/drop the
    /// library-rung entry, cell operations move/copy/drop the
    /// per-cell entry). View operations touch `ViewLinks` only: the
    /// technology registry is keyed by library/cell, so a view
    /// rename/delete/copy does not affect any of its entries, its
    /// validated clone always equals the loaded registry, and its
    /// file is not re-saved. A registry is re-saved only when its
    /// fix-up changed it (see step 4).
    ///
    /// Orchestration, under the same exclusive commit lock as
    /// [`TransactionalProjectService::commit`].
    ///
    /// Step 0 (recovery gate, see below) runs first under the lock.
    /// Step 1 loads both registries first. A malformed registry (or a
    /// filesystem read failure) is a named
    /// [`CommandError::ViewLinks`] / [`CommandError::LibraryTechnologies`]
    /// error before any write.
    ///
    /// Step 2 re-reads the snapshot under the lock, runs the same
    /// revision check as `commit` (a mismatch is a
    /// [`CommandError::RevisionConflict`] carrying the semantic
    /// [`ProjectDiff`]), applies the operation via its S0 model op,
    /// and dry-runs the fix-ups on clones of both registries (the
    /// view-level fix-up included, so a stale view link already
    /// sitting at a rename/copy destination is caught here too). A
    /// fix-up collision discovered here (for example a stale view
    /// link or technology assignment — library-rung or per-cell —
    /// already sitting at the destination) is also a named pre-write
    /// error: no journal record, snapshot, or registry file has been
    /// touched yet.
    ///
    /// Step 3 cross-file journalling: if either registry changed,
    /// a manager intent record ([`ManagerIntent`]: the revision
    /// plus each changed registry's complete post-operation
    /// contents) is published first (`.mgrready`); then the
    /// snapshot journal record is published and the snapshot
    /// saved, exactly as `commit` does. The revision increments
    /// exactly once. The intent is the commit record for the
    /// registries: before it publishes, the operation is fully
    /// absent; once the snapshot journal publishes, recovery can
    /// roll the whole operation forward from journal state alone.
    ///
    /// Step 4 atomically saves each registry whose fix-up changed it
    /// (the already-validated clones are persisted as-is; the
    /// fix-ups are not re-applied). Changed detection is the
    /// pre-existing before/after comparison: a registry is re-saved
    /// only when its validated clone differs from the originally
    /// loaded registry. That covers the cell verbs without tracking
    /// their returned counts separately — a `rename_cell` /
    /// `drop_cell` / `copy_cell` returning `1` changes the entries
    /// (clone differs, so the file is re-saved), while one returning
    /// `0` (no source entry, or a copy onto an identical destination)
    /// leaves the clone equal and nothing is re-saved. The same
    /// detection covers the view verbs (`rename_view` / `drop_view`
    /// returning `0` for a view with no link, `copy_view` returning
    /// `0` onto an identical destination), and for view operations
    /// the technology clone never differs, so that file is never
    /// re-saved. A save failure
    /// here is *post-commit*: the snapshot (and the other registry,
    /// if it saved) is already durable, so the error is
    /// [`CommandError::ManagerOperationCommittedButFixupsFailed`],
    /// which names the committed revision. Both registries are
    /// attempted so one failure does not block the other's fix-up.
    ///
    /// Step 5 retires the snapshot journal record, then the
    /// manager intent record. On a step-4 failure both records are
    /// deliberately left in place (see the crash-window rules
    /// below).
    ///
    /// Recovery gate: immediately after acquiring the lock and
    /// before step 1, any pending journal state is recovered
    /// ([`Journal::recover`] semantics, lock already held). If a
    /// manager intent still cannot be applied (its registry save
    /// keeps failing), the commit is refused with a
    /// [`CommandError::Io`] error before any write, rather than
    /// computing new after-images on top of registries an earlier
    /// committed operation has not finished updating.
    ///
    /// Crash window (cross-file journalling): the durable files
    /// are `project.icst`, `view-links.json`,
    /// `library-technology.json`, the snapshot journal record
    /// (`.ready`) and the manager intent (`.mgrready`). Recovery
    /// on open — and the recovery gate above — leaves the
    /// operation in exactly one of two states, never partial:
    ///
    /// * crash before the intent publishes (or only a `.tmp` was
    ///   left): snapshot and registries are still the old
    ///   revision; recovery removes temporaries. Fully absent.
    /// * crash after the intent publishes but before the snapshot
    ///   journal publishes: the intent's revision is newer than
    ///   the snapshot, so recovery aborts (removes) the intent
    ///   without touching the registries. Fully absent.
    /// * crash after the snapshot journal publishes (including
    ///   between the step-4 registry saves, or after both saves
    ///   but before step 5): recovery replays the snapshot record
    ///   if needed, then saves the intent's registry after-images
    ///   and retires both records. Fully applied.
    ///
    /// A step-4 save failure (non-crash) takes the third path on
    /// the next recovery: the error names the committed revision,
    /// the snapshot is authoritative, and the intent rolls the
    /// registries forward at the next open / manager commit. If
    /// the registry save keeps failing, recovery *defers* the
    /// intent (open still succeeds; see [`Journal::recover`]) and
    /// manager commits and direct registry saves refuse until it
    /// clears; the snapshot stays
    /// authoritative throughout, with stale registry entries
    /// ignored at resolve time. As a backstop the fix-up verbs
    /// remain idempotent (a copy onto an identical destination is
    /// skipped; a rename/drop with no source entries affects
    /// nothing), so a manual replay after recovery still
    /// converges (while the intent is pending, the gated direct
    /// save refuses the replay — see the scope paragraph below).
    ///
    /// Scope of the guarantee: the intent covers the two registry
    /// files this path writes. Direct single-file registry writes
    /// elsewhere (link/unlink/technology assignment in the CLI,
    /// MCP, and GUI crates) are atomic per file but publish no
    /// intents of their own; the project-layer save choke point
    /// ([`ViewLinks::save`] / [`LibraryTechnologies::save`], which
    /// every direct writer in those crates funnels through under
    /// the project commit lock) refuses named — citing the pending
    /// revision, destination byte-identical — while any
    /// `.mgrready` intent is pending, mirroring the step-0 gate
    /// above. A direct write therefore cannot be overwritten by a
    /// deferred intent's later roll-forward; it proceeds once
    /// recovery has cleared the intent. This path's own step-4
    /// saves and recovery's roll-forward use the journal-owned
    /// `save_journaled_to` bypass. The plain snapshot-only
    /// [`TransactionalProjectService::commit`] path likewise
    /// publishes no intent (it writes no registries); a pending
    /// intent from an earlier manager operation still applies at
    /// the next recovery, comparing revisions only.
    pub fn commit_manager_operation(
        &mut self,
        expected_revision: Revision,
        request_id: &str,
        actor: &str,
        operation: &ManagerOperation,
    ) -> Result<Revision, CommandError> {
        self.commit_manager_operation_with_failpoint(
            expected_revision,
            request_id,
            actor,
            operation,
            CommitFailpoint::None,
        )
    }

    /// [`TransactionalProjectService::commit_manager_operation`] with
    /// a [`CommitFailpoint`] test hook. Production callers use
    /// `commit_manager_operation` (failpoint `None`); the failpoint
    /// variants interrupt between the individual durable writes so
    /// crash-recovery tests can assert fully-applied / fully-absent
    /// outcomes at every boundary.
    pub fn commit_manager_operation_with_failpoint(
        &mut self,
        expected_revision: Revision,
        request_id: &str,
        actor: &str,
        operation: &ManagerOperation,
        failpoint: CommitFailpoint,
    ) -> Result<Revision, CommandError> {
        require_non_blank("request_id", request_id)?;
        require_non_blank("actor", actor)?;

        // Fail with the store's diagnostic before creating a lock file
        // when there is no project at all (mirrors `commit`).
        ProjectStore::open(&self.root).map_err(CommandError::Store)?;
        let _lock = project_commit_lock(&self.root)?;

        // Step 0 (recovery gate): complete any journaled state a
        // crashed or failed earlier commit left behind BEFORE
        // loading the registries, so this operation's after-images
        // are computed on converged registries. A deferred intent
        // (registry save still failing) refuses the commit before
        // any write; the snapshot/registries on disk are unchanged
        // by this attempt beyond what recovery itself applied.
        if recover_locked(&self.root).map_err(CommandError::Io)? {
            return Err(CommandError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                "manager journal recovery pending: a previous manager \
                 operation's registry fix-ups could not be applied; \
                 fix the registry write failure and retry",
            )));
        }

        // Step 1: registries first, before any write. A missing file
        // loads as empty; a malformed file is a named error.
        let view_links = ViewLinks::load(&self.root).map_err(CommandError::ViewLinks)?;
        let library_technologies =
            LibraryTechnologies::load(&self.root).map_err(CommandError::LibraryTechnologies)?;

        // Step 2: re-read under the lock and run the same revision
        // check as `commit`.
        let mut store = ProjectStore::open(&self.root).map_err(CommandError::Store)?;
        let current = store.project().clone();
        if expected_revision != current.revision {
            return Err(CommandError::RevisionConflict {
                expected: expected_revision.to_unsigned_string(),
                current: current.revision.to_unsigned_string(),
                diff: Box::new(ProjectDiff::between(
                    &self.project.snapshot(),
                    &current.snapshot(),
                )),
            });
        }

        let applied = operation.apply(&current).map_err(CommandError::Project)?;
        let revision = current.revision.next().map_err(CommandError::Revision)?;
        let next = applied.with_revision(revision);

        // Pre-commit dry-run: apply the fix-ups to clones so a
        // destination collision (or any other fix-up failure) is a
        // named error before ANY write — journal, snapshot, and both
        // registry files are still untouched.
        let mut fixed_view_links = view_links.clone();
        operation
            .apply_view_links_fixup(&mut fixed_view_links)
            .map_err(CommandError::ViewLinks)?;
        let mut fixed_library_technologies = library_technologies.clone();
        operation
            .apply_library_technologies_fixup(&mut fixed_library_technologies)
            .map_err(CommandError::LibraryTechnologies)?;

        // Step 3: cross-file journalling, then snapshot journal +
        // snapshot save (existing mechanics). Changed detection is
        // clone != original (see the method docs). The intent is
        // published only when at least one registry changed, and
        // always before the snapshot journal record.
        let view_links_changed = fixed_view_links != view_links;
        let library_technologies_changed = fixed_library_technologies != library_technologies;
        let intent = if view_links_changed || library_technologies_changed {
            Some(ManagerIntent {
                revision: next.revision,
                view_links: view_links_changed.then(|| fixed_view_links.to_json()),
                library_technologies: library_technologies_changed
                    .then(|| fixed_library_technologies.to_json()),
            })
        } else {
            None
        };
        if let Some(intent) = &intent {
            self.journal
                .publish_manager_intent(intent)
                .map_err(CommandError::Io)?;
        }
        if failpoint == CommitFailpoint::AfterManagerIntentReady {
            return Err(CommandError::InjectedTermination);
        }
        self.journal.publish(&next).map_err(CommandError::Io)?;
        if failpoint == CommitFailpoint::AfterJournalReady {
            return Err(CommandError::InjectedTermination);
        }
        store.save(next.clone()).map_err(CommandError::Store)?;
        // The snapshot is committed and authoritative from here on,
        // even if a registry save below fails: reflect it in memory
        // before attempting the fix-up persistence.
        self.project = next.clone();
        if failpoint == CommitFailpoint::AfterSnapshotSave {
            return Err(CommandError::InjectedTermination);
        }

        // Step 4: persist each changed registry from the validated
        // clones. Attempt both, collecting failures, so one failed
        // save does not block the other's fix-up. These are the
        // journal-owned saves (`save_journaled_to`): step 0's
        // recovery gate has passed and this commit just published
        // its own intent, whose after-images are exactly these
        // clones, so the direct-writer pending-intent gate must
        // not refuse them.
        let mut fixup_failures: Vec<String> = Vec::new();
        if view_links_changed && let Err(error) = fixed_view_links.save_journaled_to(&self.root) {
            fixup_failures.push(format!("view-links: {error}"));
        }
        if failpoint == CommitFailpoint::AfterViewLinksSave {
            return Err(CommandError::InjectedTermination);
        }
        if library_technologies_changed
            && let Err(error) = fixed_library_technologies.save_journaled_to(&self.root)
        {
            fixup_failures.push(format!("library-technology: {error}"));
        }
        if failpoint == CommitFailpoint::AfterLibraryTechnologiesSave {
            return Err(CommandError::InjectedTermination);
        }
        if !fixup_failures.is_empty() {
            // Post-commit: the snapshot journal record and the
            // manager intent are left in place; recovery (next
            // open, or the recovery gate of the next manager
            // commit) rolls the registries forward from the intent.
            return Err(CommandError::ManagerOperationCommittedButFixupsFailed {
                revision: next.revision,
                message: fixup_failures.join("; "),
            });
        }

        // Step 5: retire the journal records, snapshot first, then
        // the intent (a crash between them leaves an intent whose
        // revision equals the snapshot's, which recovery re-applies
        // idempotently).
        self.journal
            .retire(next.revision)
            .map_err(CommandError::Io)?;
        if intent.is_some() {
            self.journal
                .retire_manager_intent(next.revision)
                .map_err(CommandError::Io)?;
        }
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
        /// Semantic difference between the writer's expected base and the
        /// current authoritative state.
        diff: Box<ProjectDiff>,
    },
    Io(io::Error),
    Store(icstudio_project::ProjectStoreError),
    /// `view-links.json` could not be loaded, or its pre-commit
    /// fix-up dry-run for a manager operation failed (for example a
    /// destination collision). Returned before any write.
    ViewLinks(ViewLinksError),
    /// `library-technology.json` could not be loaded, or its
    /// pre-commit fix-up dry-run for a manager operation failed.
    /// Returned before any write.
    LibraryTechnologies(LibraryTechnologiesError),
    /// A manager operation's snapshot committed at `revision`, but
    /// persisting one or both registry fix-ups failed afterwards.
    ///
    /// The snapshot at `revision` is authoritative and durable,
    /// `self.project` already reflects it, and the snapshot journal
    /// record plus the manager intent record were left in place:
    /// recovery (next open, or the recovery gate of the next
    /// manager commit) rolls the registries forward from the
    /// intent's after-images. If a registry save keeps failing,
    /// recovery defers the intent and manager commits and direct
    /// registry saves refuse until it clears (see
    /// [`Journal::recover`]); the fix-ups are also
    /// idempotent, so a manual replay after recovery converges
    /// as a backstop.
    /// `message` names each registry whose save failed and its
    /// underlying error.
    ManagerOperationCommittedButFixupsFailed {
        revision: Revision,
        message: String,
    },
    /// `CommitFailpoint.AFTER_JOURNAL_READY` injected `IOException`.
    InjectedTermination,
}

impl CommandError {
    /// The semantic diff carried by a revision conflict, if this is one.
    ///
    /// The diff compares the service's last known snapshot with the current
    /// authoritative state. For a stale writer that opened at its expected
    /// revision - the normal case - that is exactly its expected base versus
    /// the current state.
    pub fn conflict_diff(&self) -> Option<&ProjectDiff> {
        match self {
            CommandError::RevisionConflict { diff, .. } => Some(diff.as_ref()),
            _ => None,
        }
    }
}

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CommandError::Invalid(m) => write!(f, "{m}"),
            CommandError::Project(e) => write!(f, "{e}"),
            CommandError::Revision(e) => write!(f, "{e}"),
            CommandError::RevisionConflict {
                expected, current, ..
            } => {
                write!(
                    f,
                    "revision conflict: expected {expected}, current {current}"
                )
            }
            CommandError::Io(e) => write!(f, "{e}"),
            CommandError::Store(e) => write!(f, "{e}"),
            CommandError::ViewLinks(e) => write!(f, "{e}"),
            CommandError::LibraryTechnologies(e) => write!(f, "{e}"),
            CommandError::ManagerOperationCommittedButFixupsFailed { revision, message } => write!(
                f,
                "manager operation committed at revision {} but registry fix-ups failed: {}; \
                 snapshot is authoritative; the manager intent rolls the registries \
                 forward on next recovery",
                revision.to_unsigned_string(),
                message
            ),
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

/// Name of the exclusive commit lock inside `.icstudio`.
const COMMIT_LOCK_FILE: &str = "commit.lock";

/// How long a writer waits for the commit lock before reporting failure,
/// and how old a lock file's mtime must be before it may be stolen (see
/// [`project_commit_lock`]).
const LOCK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
/// Poll interval while waiting for the commit lock.
const LOCK_POLL: std::time::Duration = std::time::Duration::from_millis(1);

/// Acquires the exclusive project commit lock for `root`.
///
/// This is the lock used by the commit paths in this crate
/// ([`TransactionalProjectService::commit`],
/// [`TransactionalProjectService::commit_manager_operation`], and
/// [`Journal::recover`]). Other writers of project state (the
/// view-links and registry writers in the CLI, MCP, and GUI crates)
/// should acquire the same lock through this helper before writing,
/// so every writer serializes on one sentinel. Hold the returned
/// [`ProjectCommitLock`] guard for the whole read-modify-write
/// critical section; it releases the lock when dropped.
///
/// # Lock protocol
///
/// `std` exposes no portable file locking and the crates forbid
/// `unsafe`, so the lock is a `create_new` sentinel file,
/// `<root>/.icstudio/commit.lock` (`<root>` is normalized to an
/// absolute path and the `.icstudio` directory is created if
/// needed): whoever creates it owns the critical section.
///
/// * Content: on acquisition the file is written with the owner's
///   diagnostic identity, one fact per line:
///   `pid=<process id>` then `acquired=<unix seconds>.<9-digit
///   nanoseconds>` (the acquisition time as a Unix timestamp, e.g.
///   `pid=12345` / `acquired=1700000000.123456789`). The pid is for
///   humans debugging a stuck project only: acquire never probes
///   pid liveness (`kill(pid, 0)` and friends differ per platform
///   and cannot distinguish a dead holder from a recycled pid).
/// * Contention: a contender whose `create_new` fails because the
///   file exists polls every 1 ms until a 30-second budget expires,
///   then fails with the existing timeout error
///   (`timed out waiting for lock <path> (last error: <error>)`,
///   wrapped as [`CommandError::Io`]).
/// * Stale steal: on each poll a contender also stats the file's
///   mtime. If the file is older than the same 30-second budget
///   (`age > 30s`; a mtime in the future from clock skew is never
///   stale), the contender steals the lock: it removes the file and
///   retries `create_new`. A crashed holder therefore bricks
///   commits for at most ~30 s instead of forever. Stealing is by
///   mtime age only, never by pid. Legacy lock files left by
///   crashed old binaries are *empty* (no pid/timestamp content);
///   acquire never parses the content, so an empty file is treated
///   exactly like any other lock file and becomes stealable by the
///   same age rule.
/// * Steal race bound: two stealers can both observe the same stale
///   file and both remove it; their `create_new` retries then
///   arbitrate and the loser re-enters the poll loop against the
///   winner's fresh lock. A residual narrow race remains: a stealer
///   whose remove lands *after* another stealer's `create_new`
///   deletes that fresh lock and takes over. The window is the gap
///   between the first stealer's remove and its `create_new`, and
///   stealing only happens against a lock already presumed dead
///   (older than 30 s), so the bound is accepted for this
///   sentinel protocol.
/// * Release: dropping the guard removes the lock file only if its
///   current content still equals the content this guard wrote
///   (compare-then-remove), so a displaced holder that wakes up
///   after its lock was stolen does not delete the stealer's fresh
///   lock. The compare and the remove are not atomic together, so
///   a steal landing exactly between them can still lose the new
///   lock; that microsecond window is the documented bound.
/// * Live-holder and manager-journal interaction (residual race,
///   stated plainly): a holder that is merely *slow* — paused,
///   stopped, or descheduled — for more than 30 s looks stale by
///   mtime and can be stolen from, exactly like a crashed one; the
///   protocol cannot distinguish the two, and there is no fencing
///   token revalidation before writes. Manager commits mitigate
///   the common case only: a stealer runs journal recovery
///   immediately after acquiring (rolling forward or aborting any
///   pending manager intent) before loading registries, so the
///   stealer never builds new after-images on a crashed
///   predecessor's half-applied state. A displaced live holder
///   that resumes afterwards is NOT fenced: it may still write
///   its (now stale-based) snapshot and registries over the
///   stealer's. No lock-safety claim beyond the bounds above is
///   made; eliminating this race needs an OS-held lock (for
///   example `flock`), which `std`-only code cannot provide.
pub fn project_commit_lock(root: &Path) -> Result<ProjectCommitLock, CommandError> {
    commit_lock_with_timeouts(&normalize_abs(root), LOCK_TIMEOUT, LOCK_TIMEOUT)
        .map_err(CommandError::Io)
}

/// Test seam behind [`project_commit_lock`]: like the public helper,
/// but the poll budget (`poll_timeout`, after which acquisition
/// fails with the timeout error) and the stale threshold
/// (`steal_after`, the mtime age a lock file must exceed to be
/// stolen) are parameters instead of the production 30 s constant.
///
/// `std` cannot backdate a file's mtime, so tests cannot manufacture
/// a genuinely 30 s-old lock file quickly. They instead pre-create
/// a lock file and call this seam with `steal_after =
/// Duration::ZERO` (steal any existing lock file immediately,
/// regardless of age: the zero threshold disables the age guard)
/// to stand in for "age greater than the threshold", or with a
/// large `steal_after` and a small `poll_timeout` to stand in for a
/// fresh lock that must not be stolen and must fail fast. The
/// production wrapper always passes [`LOCK_TIMEOUT`] for both.
fn commit_lock_with_timeouts(
    root: &Path,
    poll_timeout: std::time::Duration,
    steal_after: std::time::Duration,
) -> io::Result<ProjectCommitLock> {
    let directory = root.join(STATE_DIRECTORY);
    std::fs::create_dir_all(&directory)?;
    ProjectCommitLock::acquire_with_timeouts(
        directory.join(COMMIT_LOCK_FILE),
        poll_timeout,
        steal_after,
    )
}

/// Exclusive project commit lock guard. See [`project_commit_lock`]
/// for the lock protocol. The lock file is removed on drop if its
/// content still matches what this guard wrote.
#[derive(Debug)]
pub struct ProjectCommitLock {
    path: PathBuf,
    content: String,
}

impl ProjectCommitLock {
    /// Path of the `commit.lock` sentinel this guard owns.
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn acquire_with_timeouts(
        path: PathBuf,
        poll_timeout: std::time::Duration,
        steal_after: std::time::Duration,
    ) -> io::Result<Self> {
        use std::io::Write;

        let deadline = std::time::Instant::now() + poll_timeout;
        loop {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    let content = lock_file_content();
                    if let Err(error) = file
                        .write_all(content.as_bytes())
                        .and_then(|()| file.flush())
                    {
                        let _ = std::fs::remove_file(&path);
                        return Err(error);
                    }
                    return Ok(ProjectCommitLock { path, content });
                }
                Err(error) if lock_is_contended(&error) => {
                    // Steal check first, so a lock that crosses the
                    // stale threshold on the poll where the deadline
                    // also expires is stolen rather than timed out.
                    if lock_is_stale(&path, steal_after) {
                        match std::fs::remove_file(&path) {
                            Ok(()) => continue,
                            Err(remove_error) if remove_error.kind() == io::ErrorKind::NotFound => {
                                continue;
                            }
                            Err(_) => {}
                        }
                    }
                    if std::time::Instant::now() >= deadline {
                        return Err(io::Error::new(
                            io::ErrorKind::WouldBlock,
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

/// Content written to the lock file on acquisition: owner pid and
/// acquisition time as a Unix timestamp (seconds and nanoseconds),
/// one per line. Diagnostic only; see [`project_commit_lock`].
fn lock_file_content() -> String {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "pid={}\nacquired={}.{:09}\n",
        std::process::id(),
        elapsed.as_secs(),
        elapsed.subsec_nanos()
    )
}

/// Whether an existing lock file at `path` is stale under
/// `steal_after`: its mtime age exceeds the threshold. A zero
/// threshold steals any existing lock file regardless of age (test
/// seam; production never passes zero). A missing file, an
/// unstatable mtime, or a mtime in the future (clock skew) is never
/// stale. The file content is never inspected, so legacy empty
/// lock files are handled exactly like written ones.
fn lock_is_stale(path: &Path, steal_after: std::time::Duration) -> bool {
    let Ok(metadata) = std::fs::metadata(path) else {
        return false;
    };
    if steal_after.is_zero() {
        return true;
    }
    let Ok(modified) = metadata.modified() else {
        return false;
    };
    match std::time::SystemTime::now().duration_since(modified) {
        Ok(age) => age > steal_after,
        Err(_) => false,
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
fn lock_is_contended(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::AlreadyExists
        || (cfg!(windows) && error.kind() == io::ErrorKind::PermissionDenied)
}

impl Drop for ProjectCommitLock {
    fn drop(&mut self) {
        // Compare-then-remove (see the release bound in
        // `project_commit_lock`): only remove the sentinel if it
        // still carries this guard's content, so a holder displaced
        // by a stale steal cannot delete the stealer's fresh lock.
        if let Ok(current) = std::fs::read_to_string(&self.path)
            && current == self.content
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    static SEQUENCE: AtomicU64 = AtomicU64::new(0);

    fn tmpdir(tag: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "icstudio-command-lock-{tag}-{}-{unique}-{sequence}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join(STATE_DIRECTORY)).unwrap();
        dir
    }

    fn lock_path(root: &Path) -> PathBuf {
        root.join(STATE_DIRECTORY).join(COMMIT_LOCK_FILE)
    }

    fn precreate_lock(root: &Path, content: &str) -> PathBuf {
        let path = lock_path(root);
        std::fs::write(&path, content).unwrap();
        path
    }

    fn expected_pid_line() -> String {
        format!("pid={}", std::process::id())
    }

    #[test]
    fn acquire_writes_pid_and_timestamp_and_release_removes() {
        let root = tmpdir("content");
        let path = lock_path(&root);
        let guard =
            commit_lock_with_timeouts(&root, Duration::from_secs(5), Duration::from_secs(30))
                .unwrap();
        assert_eq!(guard.path(), path.as_path());
        assert!(path.exists());

        let content = std::fs::read_to_string(&path).unwrap();
        let mut lines = content.lines();
        assert_eq!(lines.next(), Some(expected_pid_line().as_str()));
        let acquired = lines.next().unwrap_or_default();
        let timestamp = acquired
            .strip_prefix("acquired=")
            .unwrap_or_else(|| panic!("second line must be a timestamp: {acquired:?}"));
        let (seconds, nanos) = timestamp
            .split_once('.')
            .unwrap_or_else(|| panic!("acquired must be <secs>.<nanos>: {timestamp:?}"));
        assert!(
            !seconds.is_empty() && seconds.bytes().all(|b| b.is_ascii_digit()),
            "{timestamp:?}"
        );
        assert_eq!(nanos.len(), 9, "{timestamp:?}");
        assert!(nanos.bytes().all(|b| b.is_ascii_digit()), "{timestamp:?}");

        drop(guard);
        assert!(!path.exists(), "release must remove our lock file");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fresh_lock_is_not_stolen_and_second_acquirer_times_out() {
        let root = tmpdir("fresh");
        let path = lock_path(&root);
        let holder =
            commit_lock_with_timeouts(&root, Duration::from_secs(5), Duration::from_secs(30))
                .unwrap();
        let holder_content = std::fs::read_to_string(&path).unwrap();

        // A fresh lock (age far below the 60 s steal threshold) must
        // not be stolen: the contender fails fast on its small poll
        // budget with the preserved timeout wording, and the
        // holder's file is untouched.
        let error =
            commit_lock_with_timeouts(&root, Duration::from_millis(50), Duration::from_secs(60))
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let message = error.to_string();
        assert!(
            message.starts_with(&format!("timed out waiting for lock {}", path.display())),
            "{message}"
        );
        assert!(message.contains("(last error: "), "{message}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            holder_content,
            "fresh lock must not be stolen or rewritten"
        );

        // After the holder releases, the same contender parameters
        // acquire immediately.
        drop(holder);
        assert!(!path.exists());
        let _contender =
            commit_lock_with_timeouts(&root, Duration::from_secs(5), Duration::from_secs(60))
                .unwrap();

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stale_lock_is_stolen_with_zero_steal_after_seam() {
        let root = tmpdir("stale");
        // A crashed holder's leftovers: pid content from a dead
        // process. std cannot backdate the mtime to a real 30 s age,
        // so the zero steal threshold stands in for age > threshold.
        let path = precreate_lock(&root, "pid=999999\nacquired=0.000000000\n");

        let guard =
            commit_lock_with_timeouts(&root, Duration::from_secs(5), Duration::ZERO).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert_ne!(content, "pid=999999\nacquired=0.000000000\n");
        assert!(
            content.starts_with(&format!("{}\n", expected_pid_line())),
            "{content:?}"
        );

        drop(guard);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_empty_lock_is_stealable_by_age() {
        let root = tmpdir("legacy-empty");
        // Old binaries left an empty sentinel behind on crash. The
        // zero steal threshold stands in for its mtime age exceeding
        // the production threshold; acquire must tolerate the empty
        // content (it never parses it) and steal the file.
        let path = precreate_lock(&root, "");

        let guard =
            commit_lock_with_timeouts(&root, Duration::from_secs(5), Duration::ZERO).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(
            content.starts_with(&format!("{}\n", expected_pid_line())),
            "{content:?}"
        );

        drop(guard);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_empty_fresh_lock_is_not_stolen() {
        let root = tmpdir("legacy-fresh");
        let path = precreate_lock(&root, "");

        // Empty content gets no special treatment: with a young age
        // relative to a 60 s threshold it is a live lock, so the
        // contender times out fast and the empty file remains.
        let error =
            commit_lock_with_timeouts(&root, Duration::from_millis(50), Duration::from_secs(60))
                .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn displaced_holder_release_does_not_remove_stealers_lock() {
        let root = tmpdir("displaced");
        let path = lock_path(&root);
        let holder =
            commit_lock_with_timeouts(&root, Duration::from_secs(5), Duration::from_secs(30))
                .unwrap();

        // Steal the holder's lock out from under it (zero threshold
        // stands in for the holder having crashed 30 s ago).
        let stealer =
            commit_lock_with_timeouts(&root, Duration::from_secs(5), Duration::ZERO).unwrap();
        let stealer_content = std::fs::read_to_string(&path).unwrap();

        // The displaced holder's drop must leave the stealer's lock
        // in place; the stealer's own drop then removes it.
        drop(holder);
        assert!(
            path.exists(),
            "displaced holder must not remove the new lock"
        );
        assert_eq!(std::fs::read_to_string(&path).unwrap(), stealer_content);

        drop(stealer);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn public_helper_acquires_writes_content_and_releases() {
        let root = tmpdir("public");
        let path = lock_path(&normalize_abs(&root));

        let guard = project_commit_lock(&root).unwrap();
        assert_eq!(guard.path(), path.as_path());
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(
            content.starts_with(&format!("{}\n", expected_pid_line())),
            "{content:?}"
        );

        drop(guard);
        assert!(!path.exists());

        // Reacquiring after release succeeds (no stale file left).
        let _again = project_commit_lock(&root).unwrap();
        assert!(path.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manager_intent_round_trips_payloads_with_newlines() {
        let intent = ManagerIntent {
            revision: Revision(42),
            view_links: Some("{\n  \"schemaVersion\": 1,\n  \"links\": []\n}".to_string()),
            library_technologies: None,
        };
        assert_eq!(ManagerIntent::decode(&intent.encode()).unwrap(), intent);

        let both = ManagerIntent {
            revision: Revision(0),
            view_links: None,
            library_technologies: Some("line1\nline2\n".to_string()),
        };
        assert_eq!(ManagerIntent::decode(&both.encode()).unwrap(), both);

        let neither = ManagerIntent {
            revision: Revision(7),
            view_links: None,
            library_technologies: None,
        };
        assert_eq!(ManagerIntent::decode(&neither.encode()).unwrap(), neither);
    }

    #[test]
    fn manager_intent_decode_rejects_corruption() {
        let intent = ManagerIntent {
            revision: Revision(3),
            view_links: Some("{}".to_string()),
            library_technologies: Some("[]".to_string()),
        };
        let encoded = intent.encode();
        // Truncated payload.
        assert!(ManagerIntent::decode(&encoded[..encoded.len() - 3]).is_err());
        // Trailing bytes.
        assert!(ManagerIntent::decode(&format!("{encoded}x")).is_err());
        // Wrong magic.
        assert!(ManagerIntent::decode("garbage\n").is_err());
        // Length lies about the payload size.
        let lying = encoded.replacen("view-links-bytes\t2", "view-links-bytes\t9", 1);
        assert!(ManagerIntent::decode(&lying).is_err());
    }
}
