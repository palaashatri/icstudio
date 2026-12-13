//! Library/cell/view manager tools (`project.copyLibrary` and kin) and
//! per-library technology tools (`library.attachTechnology` and kin).
//!
//! The manager tools are thin MCP adapters over
//! [`icstudio_command::TransactionalProjectService::commit_manager_operation`]:
//! the same revision-checked, journal-backed service path the CLI project
//! mutations use, including the view-links and library-technology registry
//! fix-ups the service performs after the snapshot commits. Every manager
//! tool takes an explicit `expectedRevision` guard; a stale guard is the
//! service's `revision conflict: expected N, current M` wording verbatim
//! as a `-32004` execution failure (other failures `-32001`), and
//! nothing is written. On success
//! the structured result is the post-commit project summary
//! ([`icstudio_project::ProjectSnapshot::summary_json`]), exactly the
//! shape the CLI `project add-*` mutations print and `project.inspect`
//! returns.
//!
//! The library-technology tools read and write the per-library (and,
//! optionally, per-cell) assignment registry
//! ([`icstudio_project::LibraryTechnologies`],
//! `.icstudio/library-technology.json`) that binds one library name —
//! and, for a cell entry, one cell within it — to one stored
//! technology name. `library.attachTechnology` validates the library
//! (and the cell, when given) against the authoritative snapshot and
//! the technology against the technology store before anything is
//! written; `library.detachTechnology` clears the assignment
//! idempotently (the cell rung only when `cell` is given);
//! `library.attachedTechnology` reports the assignment and whether the
//! named technology is still stored. Unlike `technology.attach`, these
//! records are per-library/per-cell assignments in a registry the
//! manager fix-ups maintain: they are not the workspace-session
//! record, and they never enter the authoritative project snapshot.
//! The registry writers (`library.attachTechnology` and
//! `library.detachTechnology`) serialize their load-modify-save
//! under the public project commit lock
//! ([`project_commit_lock`]), the same sentinel the transactional
//! manager path holds across its registry fix-ups, so a registry
//! writer never interleaves with a manager commit. Validation
//! (snapshot and technology-store reads) runs outside that lock,
//! as before; the workspace-session and per-layout sidecar writers
//! (`technology.attach`/`detach`, `layout.attachTechnology`) are
//! not under this lock and keep their existing semantics.

use icstudio_command::{ManagerOperation, TransactionalProjectService, project_commit_lock};
use icstudio_platform::json::JsonValue;
use icstudio_project::{LibraryTechnologies, Revision, TechnologyStore};

use crate::tools::{json_string, optional_bool, optional_string, required_u64, tool_result};
use crate::{McpServer, error_response};

/// A required string argument, named in the `-32602` message when the
/// value is present but wrong-typed (the `technology.attach` /
/// `layout.attachTechnology` discipline): a missing field already names
/// itself through [`crate::tools::required_string`].
fn named_required_string(arguments: &JsonValue, key: &str) -> Result<String, String> {
    match crate::tools::required_string(arguments, key) {
        Ok(value) => Ok(value),
        Err(message) if message.contains(&format!("'{key}'")) => Err(message),
        Err(message) => Err(format!("invalid '{key}': {message}; expected a string")),
    }
}

/// An optional string argument, named in the `-32602` message when the
/// value is present but wrong-typed.
fn named_optional_string(arguments: &JsonValue, key: &str) -> Result<Option<String>, String> {
    match optional_string(arguments, key) {
        Ok(value) => Ok(value),
        Err(message) => Err(format!("invalid '{key}': {message}; expected a string")),
    }
}

/// The `expectedRevision` guard of a manager tool, or its `-32602`
/// message: a missing, wrong-typed, float, or negative value is an
/// invalid parameter.
fn manager_expected_revision(arguments: &JsonValue) -> Result<u64, String> {
    required_u64(arguments, "expectedRevision")
}

/// Commits one manager operation through the transactional service and
/// renders the post-commit project summary, mirroring the CLI
/// `commit_mutation` precedent: the service is opened on the active
/// project, the commit runs with the server-side request id
/// `mcp-<pid>-<expectedRevision>` and actor `mcp` (the CLI's
/// `cli-<pid>-<revision>` / `cli` defaults under the MCP name), and the
/// structured result is `service.snapshot().summary_json()` after the
/// commit. Every service failure is a `-32001` carrying the service
/// wording verbatim, except a revision conflict, which is `-32004`.
fn commit_manager_tool(
    server: &McpServer,
    id: &str,
    expected_revision: u64,
    operation: &ManagerOperation,
) -> String {
    let Some(active) = &server.active_project else {
        return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
    };
    let mut service = match TransactionalProjectService::open(active) {
        Ok(service) => service,
        Err(error) => return error_response(id, -32001, &error.to_string()),
    };
    let request_id = format!(
        "mcp-{}-{}",
        std::process::id(),
        Revision(expected_revision).to_unsigned_string()
    );
    match service.commit_manager_operation(
        Revision(expected_revision),
        &request_id,
        "mcp",
        operation,
    ) {
        Ok(_) => tool_result(id, &service.snapshot().summary_json()),
        Err(error) => {
            let message = error.to_string();
            error_response(id, crate::execution_error_code(&message), &message)
        }
    }
}

/// The authoritative snapshot of the active project, for the
/// library-technology tools' library validation.
fn active_snapshot(active: &std::path::Path) -> Result<icstudio_project::ProjectSnapshot, String> {
    TransactionalProjectService::open(active)
        .map(|service| service.snapshot())
        .map_err(|error| error.to_string())
}

/// Requires `library` to name a library of `snapshot`, with the project
/// model's own `library '<name>' does not exist` wording.
fn require_snapshot_library(
    snapshot: &icstudio_project::ProjectSnapshot,
    library: &str,
) -> Result<(), String> {
    if snapshot.libraries.contains_key(library) {
        Ok(())
    } else {
        Err(format!("library '{library}' does not exist"))
    }
}

/// Requires `cell` to name a cell of `library` in `snapshot`, with the
/// project model's own `cell '<library>/<cell>' does not exist`
/// wording. Callers validate the library first, so an unknown library
/// never reaches this check.
fn require_snapshot_cell(
    snapshot: &icstudio_project::ProjectSnapshot,
    library: &str,
    cell: &str,
) -> Result<(), String> {
    match snapshot.libraries.get(library) {
        Some(library_entry) if library_entry.cells.contains_key(cell) => Ok(()),
        _ => Err(format!("cell '{library}/{cell}' does not exist")),
    }
}

impl McpServer {
    /// `project.copyLibrary`: copy the library `source` to `newName`
    /// (re-deriving every id below it) through
    /// [`TransactionalProjectService::commit_manager_operation`],
    /// mirroring the CLI project-mutation semantics. The manager
    /// fix-ups duplicate the source library's view links and its
    /// library-technology assignment under the new name.
    ///
    /// Missing or wrong-typed `source`/`newName`/`expectedRevision`
    /// fields are invalid parameters (`-32602`), checked before the
    /// active-project requirement (`-32003`). An unknown source and an
    /// existing `newName` are the project model's named `-32001`
    /// errors (`library '<name>' does not exist` / `library '<name>'
    /// already exists`); a stale `expectedRevision` is the service's
    /// `revision conflict: expected N, current M` verbatim as `-32004`;
    /// none of them writes anything. On success the structured result
    /// is the post-commit project summary, at the bumped revision.
    pub(crate) fn project_copy_library_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let source = match named_required_string(arguments, "source") {
            Ok(source) => source,
            Err(message) => return error_response(id, -32602, &message),
        };
        let new_name = match named_required_string(arguments, "newName") {
            Ok(new_name) => new_name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match manager_expected_revision(arguments) {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let operation = ManagerOperation::CopyLibrary { source, new_name };
        commit_manager_tool(self, id, expected_revision, &operation)
    }

    /// `project.renameLibrary`: rename the library `oldName` to
    /// `newName`, keeping its identity (and every id below it),
    /// through [`TransactionalProjectService::commit_manager_operation`].
    /// The manager fix-ups rekey the library's view links and its
    /// library-technology assignment to the new name.
    ///
    /// `oldName`/`newName`/`expectedRevision` validation, the
    /// `-32602`-before-`-32003` ordering, and the stale-revision
    /// `-32004` are exactly as for `project.copyLibrary` (other failures `-32001`); an unknown
    /// `oldName` is `library '<name>' does not exist` and an existing
    /// `newName` (including renaming to itself) is `library '<name>'
    /// already exists`, neither of which writes anything. On success
    /// the structured result is the post-commit project summary.
    pub(crate) fn project_rename_library_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let old_name = match named_required_string(arguments, "oldName") {
            Ok(old_name) => old_name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let new_name = match named_required_string(arguments, "newName") {
            Ok(new_name) => new_name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match manager_expected_revision(arguments) {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let operation = ManagerOperation::RenameLibrary { old_name, new_name };
        commit_manager_tool(self, id, expected_revision, &operation)
    }

    /// `project.deleteLibrary`: delete the library `name` through
    /// [`TransactionalProjectService::commit_manager_operation`]. A
    /// library with cells requires `cascade:true`; without it the
    /// refusal is the project model's `cannot delete library '<name>':
    /// <k> cells (use cascade)` as a `-32001` naming the exact cell
    /// count, and nothing is written. With `cascade` the whole subtree
    /// is removed and the manager fix-ups drop the library's view
    /// links and its library-technology assignment.
    ///
    /// Missing or wrong-typed `name`/`expectedRevision` fields and a
    /// wrong-typed `cascade` are invalid parameters (`-32602`), checked
    /// before the active-project requirement (`-32003`); an unknown
    /// library is `library '<name>' does not exist` (`-32001`); a
    /// stale `expectedRevision` is `-32004`. On success the structured result is
    /// the post-commit project summary.
    pub(crate) fn project_delete_library_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match named_required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cascade = match optional_bool(arguments, "cascade") {
            Ok(cascade) => cascade,
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'cascade': {message}; expected a boolean"),
                );
            }
        };
        let expected_revision = match manager_expected_revision(arguments) {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let operation = ManagerOperation::DeleteLibrary { name, cascade };
        commit_manager_tool(self, id, expected_revision, &operation)
    }

    /// `project.copyCell`: copy the cell `cell` of the library
    /// `library` to `newCell` in `newLibrary` (default: `library`
    /// itself), re-deriving the cell and view ids, through
    /// [`TransactionalProjectService::commit_manager_operation`]. The
    /// manager fix-ups duplicate the source cell's view links under
    /// the destination cell; the library-technology registry (keyed by
    /// library only) is untouched by cell operations.
    ///
    /// Missing or wrong-typed `library`/`cell`/`newCell`/
    /// `expectedRevision` fields (and a wrong-typed `newLibrary`) are
    /// invalid parameters (`-32602`), checked before the
    /// active-project requirement (`-32003`). An unknown source
    /// library/cell or destination library and an existing destination
    /// cell are the project model's named `-32001` errors; a stale
    /// `expectedRevision` is `-32004`; none of them writes anything. On
    /// success the structured result is the post-commit project
    /// summary.
    pub(crate) fn project_copy_cell_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cell = match named_required_string(arguments, "cell") {
            Ok(cell) => cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let new_cell = match named_required_string(arguments, "newCell") {
            Ok(new_cell) => new_cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let new_library = match named_optional_string(arguments, "newLibrary") {
            Ok(new_library) => new_library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match manager_expected_revision(arguments) {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let operation = ManagerOperation::CopyCell {
            dest_library: new_library.unwrap_or_else(|| library.clone()),
            source_library: library,
            source_cell: cell,
            dest_cell: new_cell,
        };
        commit_manager_tool(self, id, expected_revision, &operation)
    }

    /// `project.renameCell`: rename the cell `oldName` in `library` to
    /// `newName`, keeping its identity and every view id below it,
    /// through [`TransactionalProjectService::commit_manager_operation`].
    /// The manager fix-ups rekey the cell's view links under the new
    /// cell name.
    ///
    /// Missing or wrong-typed `library`/`oldName`/`newName`/
    /// `expectedRevision` fields are invalid parameters (`-32602`),
    /// checked before the active-project requirement (`-32003`). An
    /// unknown library is `library '<name>' does not exist`, an unknown
    /// cell is `cell '<library>/<old>' does not exist`, and an existing
    /// `newName` (including renaming to itself) is `cell
    /// '<library>/<new>' already exists` -- all `-32001` with the
    /// project model's wording, none of which writes anything. On
    /// success the structured result is the post-commit project
    /// summary.
    pub(crate) fn project_rename_cell_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let old_name = match named_required_string(arguments, "oldName") {
            Ok(old_name) => old_name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let new_name = match named_required_string(arguments, "newName") {
            Ok(new_name) => new_name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match manager_expected_revision(arguments) {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let operation = ManagerOperation::RenameCell {
            library,
            old_name,
            new_name,
        };
        commit_manager_tool(self, id, expected_revision, &operation)
    }

    /// `project.deleteCell`: delete the cell `cell` of the library
    /// `library` through
    /// [`TransactionalProjectService::commit_manager_operation`]. A
    /// cell with views requires `cascade:true`; without it the refusal
    /// is the project model's `cannot delete cell '<library>/<cell>':
    /// <k> views (use cascade)` as a `-32001` naming the exact view
    /// count, and nothing is written. With `cascade` the cell and its
    /// views are removed and the manager fix-ups drop the cell's view
    /// links.
    ///
    /// Missing or wrong-typed `library`/`cell`/`expectedRevision`
    /// fields and a wrong-typed `cascade` are invalid parameters
    /// (`-32602`), checked before the active-project requirement
    /// (`-32003`); an unknown library or cell is the project model's
    /// named `-32001`; a stale `expectedRevision` is `-32004`. On success
    /// the structured result is the post-commit project summary.
    pub(crate) fn project_delete_cell_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cell = match named_required_string(arguments, "cell") {
            Ok(cell) => cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cascade = match optional_bool(arguments, "cascade") {
            Ok(cascade) => cascade,
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'cascade': {message}; expected a boolean"),
                );
            }
        };
        let expected_revision = match manager_expected_revision(arguments) {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let operation = ManagerOperation::DeleteCell {
            library,
            cell_name: cell,
            cascade,
        };
        commit_manager_tool(self, id, expected_revision, &operation)
    }

    /// `project.copyView`: copy the view `name` of the cell `cell` of
    /// the library `library` to `newName` in `newCell` of `newLibrary`
    /// (each destination defaulting to its source), re-deriving the
    /// view id and preserving its kind, through
    /// [`TransactionalProjectService::commit_manager_operation`]. The
    /// manager fix-ups duplicate the source view's link under the
    /// destination view; the library-technology registry (keyed by
    /// library and cell only) is untouched by view operations.
    ///
    /// Missing or wrong-typed `library`/`cell`/`name`/`newName`/
    /// `expectedRevision` fields (and a wrong-typed `newLibrary` or
    /// `newCell`) are invalid parameters (`-32602`), checked before
    /// the active-project requirement (`-32003`). An unknown source
    /// library/cell/view or destination library/cell and an existing
    /// destination view are the project model's named `-32001`
    /// errors; a stale `expectedRevision` is `-32004`; none of them writes
    /// anything. On success the structured result is the post-commit
    /// project summary.
    pub(crate) fn project_copy_view_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cell = match named_required_string(arguments, "cell") {
            Ok(cell) => cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let name = match named_required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let new_name = match named_required_string(arguments, "newName") {
            Ok(new_name) => new_name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let new_library = match named_optional_string(arguments, "newLibrary") {
            Ok(new_library) => new_library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let new_cell = match named_optional_string(arguments, "newCell") {
            Ok(new_cell) => new_cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match manager_expected_revision(arguments) {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let operation = ManagerOperation::CopyView {
            source_library: library.clone(),
            source_cell: cell.clone(),
            source_view: name,
            dest_library: new_library.unwrap_or(library),
            dest_cell: new_cell.unwrap_or(cell),
            dest_view: new_name,
        };
        commit_manager_tool(self, id, expected_revision, &operation)
    }

    /// `project.renameView`: rename the view `oldName` in `library` /
    /// `cell` to `newName`, keeping its identity and kind, through
    /// [`TransactionalProjectService::commit_manager_operation`]. The
    /// manager fix-ups rekey the view's link under the new view name.
    ///
    /// Missing or wrong-typed `library`/`cell`/`oldName`/`newName`/
    /// `expectedRevision` fields are invalid parameters (`-32602`),
    /// checked before the active-project requirement (`-32003`). An
    /// unknown library is `library '<name>' does not exist`, an unknown
    /// cell is `cell '<library>/<cell>' does not exist`, an unknown
    /// view is `view '<library>/<cell>/<old>' does not exist`, and an
    /// existing `newName` (including renaming to itself) is `view
    /// '<library>/<cell>/<new>' already exists` -- all `-32001` with
    /// the project model's wording, none of which writes anything. On
    /// success the structured result is the post-commit project
    /// summary.
    pub(crate) fn project_rename_view_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cell = match named_required_string(arguments, "cell") {
            Ok(cell) => cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let old_name = match named_required_string(arguments, "oldName") {
            Ok(old_name) => old_name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let new_name = match named_required_string(arguments, "newName") {
            Ok(new_name) => new_name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match manager_expected_revision(arguments) {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let operation = ManagerOperation::RenameView {
            library,
            cell,
            old_name,
            new_name,
        };
        commit_manager_tool(self, id, expected_revision, &operation)
    }

    /// `project.deleteView`: delete the view `name` of the cell `cell`
    /// of the library `library` through
    /// [`TransactionalProjectService::commit_manager_operation`]. Views
    /// are leaves, so there is no cascade argument: deleting an
    /// existing view is always allowed, the emptied cell remains, and
    /// the manager fix-ups drop the view's link.
    ///
    /// Missing or wrong-typed `library`/`cell`/`name`/
    /// `expectedRevision` fields are invalid parameters (`-32602`),
    /// checked before the active-project requirement (`-32003`); an
    /// unknown library, cell, or view is the project model's named
    /// `-32001`; a stale `expectedRevision` is `-32004`. On success the
    /// structured result is the post-commit project summary.
    pub(crate) fn project_delete_view_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cell = match named_required_string(arguments, "cell") {
            Ok(cell) => cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let name = match named_required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match manager_expected_revision(arguments) {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        let operation = ManagerOperation::DeleteView {
            library,
            cell,
            name,
        };
        commit_manager_tool(self, id, expected_revision, &operation)
    }

    /// `library.attachTechnology`: record the stored technology `name`
    /// as the technology of the project library `library` — or, with
    /// the optional `cell` argument, of the one cell `cell` of that
    /// library — in the per-library/per-cell assignment registry
    /// ([`icstudio_project::LibraryTechnologies`],
    /// `.icstudio/library-technology.json`). The cell rung takes
    /// precedence over the library rung in the effective-technology
    /// resolution for `layout.route` and `drc.run` (sidecar > cell >
    /// library > workspace); attaching one rung never touches the
    /// other.
    ///
    /// A missing or wrong-typed `library` or `name`, and a
    /// wrong-typed `cell`, are invalid parameters (`-32602` naming
    /// the field), checked before the active-project requirement
    /// (`-32003`), as in the neighbouring technology tools. The
    /// library is validated against the authoritative snapshot FIRST
    /// (`library '<library>' does not exist`, the project model's
    /// wording), then the cell (when given, `cell '<library>/<cell>'
    /// does not exist`), then the technology against the store (the
    /// `technology.attach` membership check, `unknown technology
    /// '<name>'`) -- all before anything is written, so an unknown
    /// library, cell, or technology, a malformed registry, or any
    /// store failure is a named `-32001` and leaves the registry
    /// untouched. Once validation has passed, the registry
    /// load-modify-save runs under the public project commit lock
    /// ([`project_commit_lock`]): a lock failure (timeout or I/O) is
    /// a `-32001` carrying the lock error's wording verbatim and
    /// leaves the registry untouched. On success the assignment is
    /// persisted atomically (replacing any previous assignment of
    /// the addressed rung) and the structured result is
    /// `{"library":"<library>","technology":"<name>"}` for the library
    /// rung, or `{"library":"<library>","cell":"<cell>","technology":
    /// "<name>"}` for the cell rung. No project revision is bumped:
    /// the registry is separate from the authoritative snapshot.
    pub(crate) fn library_attach_technology_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cell = match named_optional_string(arguments, "cell") {
            Ok(cell) => cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let name = match named_required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let snapshot = match active_snapshot(active) {
            Ok(snapshot) => snapshot,
            Err(message) => return error_response(id, -32001, &message),
        };
        if let Err(message) = require_snapshot_library(&snapshot, &library) {
            return error_response(id, -32001, &message);
        }
        if let Some(cell) = &cell
            && let Err(message) = require_snapshot_cell(&snapshot, &library, cell)
        {
            return error_response(id, -32001, &message);
        }
        let technologies = match TechnologyStore::list(active) {
            Ok(technologies) => technologies,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        if !technologies.contains(&name) {
            return error_response(id, -32001, &format!("unknown technology '{name}'"));
        }
        // Validation (snapshot and technology store) ran outside the
        // lock, as before. The registry load-modify-save below runs
        // under the public project commit lock, held across the
        // whole section, so it cannot interleave with a manager
        // commit's registry fix-ups. A lock failure is a `-32001`
        // with the lock error's wording verbatim, before the
        // registry is touched.
        let _commit_lock = match project_commit_lock(active) {
            Ok(lock) => lock,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let mut registry = match LibraryTechnologies::load(active) {
            Ok(registry) => registry,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let assigned = match &cell {
            Some(cell) => registry.set_cell(&library, cell, &name),
            None => registry.set(&library, &name),
        };
        if let Err(error) = assigned {
            return error_response(id, -32001, &error.to_string());
        }
        match LibraryTechnologies::save(active, &registry) {
            Ok(()) => tool_result(
                id,
                &match &cell {
                    Some(cell) => format!(
                        "{{\"library\":{},\"cell\":{},\"technology\":{}}}",
                        json_string(&library),
                        json_string(cell),
                        json_string(&name)
                    ),
                    None => format!(
                        "{{\"library\":{},\"technology\":{}}}",
                        json_string(&library),
                        json_string(&name)
                    ),
                },
            ),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `library.detachTechnology`: clear the per-library technology
    /// assignment of `library`
    /// ([`icstudio_project::LibraryTechnologies`]), so the library has
    /// no assigned technology until a later
    /// `library.attachTechnology`. With the optional `cell` argument
    /// only that cell's rung assignment is cleared; the library rung
    /// (and every other cell) is untouched, so the cell falls back to
    /// the library rung in the effective-technology precedence
    /// (sidecar > cell > library > workspace).
    ///
    /// A missing or wrong-typed `library`, and a wrong-typed `cell`,
    /// are invalid parameters (`-32602` naming the field), checked
    /// before the active-project requirement (`-32003`). The library
    /// is validated against the authoritative snapshot before
    /// anything is written (and the cell too, when given): an unknown
    /// library is the project model's `library '<library>' does not
    /// exist` as a `-32001`, an unknown cell is `cell
    /// '<library>/<cell>' does not exist`, as are a malformed registry
    /// and any save failure (with the registry wording verbatim), and
    /// each leaves the registry untouched. Once validation has
    /// passed, the registry load (and the save, when an assignment
    /// was cleared) runs under the public project commit lock
    /// ([`project_commit_lock`]): a lock failure (timeout or I/O)
    /// is a `-32001` carrying the lock error's wording verbatim
    /// and leaves the registry untouched. The detach is idempotent:
    /// a library (or cell) with no assignment succeeds unchanged
    /// (nothing is written, and no registry file is created). On
    /// success the structured result is
    /// `{"library":"<library>","technology":null}`, with a `"cell"`
    /// member added for the cell rung, and no project revision is
    /// bumped.
    pub(crate) fn library_detach_technology_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cell = match named_optional_string(arguments, "cell") {
            Ok(cell) => cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let snapshot = match active_snapshot(active) {
            Ok(snapshot) => snapshot,
            Err(message) => return error_response(id, -32001, &message),
        };
        if let Err(message) = require_snapshot_library(&snapshot, &library) {
            return error_response(id, -32001, &message);
        }
        if let Some(cell) = &cell
            && let Err(message) = require_snapshot_cell(&snapshot, &library, cell)
        {
            return error_response(id, -32001, &message);
        }
        // Validation (the authoritative snapshot) ran outside the
        // lock, as before. The registry load-modify-save below runs
        // under the public project commit lock, held across the
        // whole section (the idempotent no-op path included: it
        // still loads under the lock, it just saves nothing), so it
        // cannot interleave with a manager commit's registry
        // fix-ups. A lock failure is a `-32001` with the lock
        // error's wording verbatim, before the registry is touched.
        let _commit_lock = match project_commit_lock(active) {
            Ok(lock) => lock,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let mut registry = match LibraryTechnologies::load(active) {
            Ok(registry) => registry,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let cleared = match &cell {
            Some(cell) => registry.clear_cell(&library, cell),
            None => registry.clear(&library),
        };
        let cleared = match cleared {
            Ok(cleared) => cleared,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        // Idempotent: a library (or cell) with no assignment succeeds
        // unchanged and writes nothing (no registry file is created
        // either).
        if cleared.is_some()
            && let Err(error) = LibraryTechnologies::save(active, &registry)
        {
            return error_response(id, -32001, &error.to_string());
        }
        tool_result(
            id,
            &match &cell {
                Some(cell) => format!(
                    "{{\"library\":{},\"cell\":{},\"technology\":null}}",
                    json_string(&library),
                    json_string(cell)
                ),
                None => format!(
                    "{{\"library\":{},\"technology\":null}}",
                    json_string(&library)
                ),
            },
        )
    }

    /// `library.attachedTechnology`: the technology assigned to the
    /// project library `library` in the per-library assignment
    /// registry ([`icstudio_project::LibraryTechnologies`],
    /// `.icstudio/library-technology.json`), as
    /// `{"library":"<library>","technology":<name|null>,"exists":<bool>}`.
    /// With the optional `cell` argument it instead echoes the cell
    /// rung entry for `(library, cell)` as
    /// `{"library":"<library>","cell":"<cell>","technology":<name|null>,
    /// "exists":<bool>}` (the cell rung outranks the library rung in
    /// the effective-technology precedence sidecar > cell > library >
    /// workspace, but this read reports exactly the addressed rung and
    /// never falls through to the other).
    ///
    /// A missing or wrong-typed `library`, and a wrong-typed `cell`,
    /// are invalid parameters (`-32602` naming the field), checked
    /// before the active-project requirement (`-32003`). The library
    /// is validated against the authoritative snapshot (and the cell
    /// too, when given): an unknown library is the project model's
    /// `library '<library>' does not exist` as a `-32001`, an unknown
    /// cell is `cell '<library>/<cell>' does not exist`, as are a
    /// malformed registry and any store failure (with their wording
    /// verbatim). `technology` is the assigned name, or `null` when
    /// the addressed rung has no assignment; `exists` is whether the
    /// technology store currently lists that name (`false` when
    /// nothing is assigned, and `false` -- still a success -- when the
    /// assigned technology is no longer stored). Nothing is written.
    pub(crate) fn library_attached_technology_tool(
        &self,
        id: &str,
        arguments: &JsonValue,
    ) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
            Err(message) => return error_response(id, -32602, &message),
        };
        let cell = match named_optional_string(arguments, "cell") {
            Ok(cell) => cell,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let snapshot = match active_snapshot(active) {
            Ok(snapshot) => snapshot,
            Err(message) => return error_response(id, -32001, &message),
        };
        if let Err(message) = require_snapshot_library(&snapshot, &library) {
            return error_response(id, -32001, &message);
        }
        if let Some(cell) = &cell
            && let Err(message) = require_snapshot_cell(&snapshot, &library, cell)
        {
            return error_response(id, -32001, &message);
        }
        let registry = match LibraryTechnologies::load(active) {
            Ok(registry) => registry,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let technology = match &cell {
            Some(cell) => registry.get_cell(&library, cell).map(str::to_string),
            None => registry.get(&library).map(str::to_string),
        };
        let exists = match &technology {
            Some(name) => match TechnologyStore::list(active) {
                Ok(names) => names.contains(name),
                Err(error) => return error_response(id, -32001, &error.to_string()),
            },
            None => false,
        };
        let technology_json = match &technology {
            Some(name) => json_string(name),
            None => "null".to_string(),
        };
        tool_result(
            id,
            &match &cell {
                Some(cell) => format!(
                    "{{\"library\":{},\"cell\":{},\"technology\":{technology_json},\"exists\":{exists}}}",
                    json_string(&library),
                    json_string(cell)
                ),
                None => format!(
                    "{{\"library\":{},\"technology\":{technology_json},\"exists\":{exists}}}",
                    json_string(&library)
                ),
            },
        )
    }
}
