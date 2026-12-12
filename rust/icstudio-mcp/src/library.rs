//! Library/cell manager tools (`project.copyLibrary` and kin) and
//! per-library technology tools (`library.attachTechnology` and kin).
//!
//! The manager tools are thin MCP adapters over
//! [`icstudio_command::TransactionalProjectService::commit_manager_operation`]:
//! the same revision-checked, journal-backed service path the CLI project
//! mutations use, including the view-links and library-technology registry
//! fix-ups the service performs after the snapshot commits. Every manager
//! tool takes an explicit `expectedRevision` guard; a stale guard is the
//! service's `revision conflict: expected N, current M` wording verbatim
//! as a `-32001` execution failure, and nothing is written. On success
//! the structured result is the post-commit project summary
//! ([`icstudio_project::ProjectSnapshot::summary_json`]), exactly the
//! shape the CLI `project add-*` mutations print and `project.inspect`
//! returns.
//!
//! The library-technology tools read and write the per-library
//! assignment registry ([`icstudio_project::LibraryTechnologies`],
//! `.icstudio/library-technology.json`) that binds one library name to
//! one stored technology name. `library.attachTechnology` validates the
//! library against the authoritative snapshot and the technology
//! against the technology store before anything is written;
//! `library.detachTechnology` clears the assignment idempotently;
//! `library.attachedTechnology` reports the assignment and whether the
//! named technology is still stored. Unlike `technology.attach`, these
//! records are per-library assignments in a registry the manager
//! fix-ups maintain: they are not the workspace-session record, and
//! they never enter the authoritative project snapshot.

use icstudio_command::{ManagerOperation, TransactionalProjectService};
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
/// commit. Every service failure -- revision conflict included -- is a
/// `-32001` carrying the service wording verbatim.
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
        Err(error) => error_response(id, -32001, &error.to_string()),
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
    /// already exists`), as is a stale `expectedRevision` (the
    /// service's `revision conflict: expected N, current M` verbatim);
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
    /// `-32001` are exactly as for `project.copyLibrary`; an unknown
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
    /// library is `library '<name>' does not exist` (`-32001`), as is a
    /// stale `expectedRevision`. On success the structured result is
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
    /// cell are the project model's named `-32001` errors, as is a
    /// stale `expectedRevision`; none of them writes anything. On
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
    /// named `-32001`, as is a stale `expectedRevision`. On success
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

    /// `library.attachTechnology`: record the stored technology `name`
    /// as the technology of the project library `library` in the
    /// per-library assignment registry
    /// ([`icstudio_project::LibraryTechnologies`],
    /// `.icstudio/library-technology.json`).
    ///
    /// A missing or wrong-typed `library` or `name` is an invalid
    /// parameter (`-32602` naming the field), checked before the
    /// active-project requirement (`-32003`), as in the neighbouring
    /// technology tools. The library is validated against the
    /// authoritative snapshot FIRST (`library '<library>' does not
    /// exist`, the project model's wording), then the technology
    /// against the store (the `technology.attach` membership check,
    /// `unknown technology '<name>'`) -- both before anything is
    /// written, so an unknown library or technology, a malformed
    /// registry, or any store failure is a named `-32001` and leaves
    /// the registry untouched. On success the assignment is persisted
    /// atomically (replacing any previous assignment of the library)
    /// and the structured result is
    /// `{"library":"<library>","technology":"<name>"}`. No project
    /// revision is bumped: the registry is separate from the
    /// authoritative snapshot.
    pub(crate) fn library_attach_technology_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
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
        let technologies = match TechnologyStore::list(active) {
            Ok(technologies) => technologies,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        if !technologies.contains(&name) {
            return error_response(id, -32001, &format!("unknown technology '{name}'"));
        }
        let mut registry = match LibraryTechnologies::load(active) {
            Ok(registry) => registry,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        if let Err(error) = registry.set(&library, &name) {
            return error_response(id, -32001, &error.to_string());
        }
        match LibraryTechnologies::save(active, &registry) {
            Ok(()) => tool_result(
                id,
                &format!(
                    "{{\"library\":{},\"technology\":{}}}",
                    json_string(&library),
                    json_string(&name)
                ),
            ),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `library.detachTechnology`: clear the per-library technology
    /// assignment of `library`
    /// ([`icstudio_project::LibraryTechnologies`]), so the library has
    /// no assigned technology until a later
    /// `library.attachTechnology`.
    ///
    /// A missing or wrong-typed `library` is an invalid parameter
    /// (`-32602` naming the field), checked before the active-project
    /// requirement (`-32003`). The library is validated against the
    /// authoritative snapshot before anything is written: an unknown
    /// library is the project model's `library '<library>' does not
    /// exist` as a `-32001`, as are a malformed registry and any save
    /// failure (with the registry wording verbatim), and each leaves
    /// the registry untouched. The detach is idempotent: a library
    /// with no assignment succeeds unchanged (nothing is written, and
    /// no registry file is created). On success the structured result
    /// is `{"library":"<library>","technology":null}` and no project
    /// revision is bumped.
    pub(crate) fn library_detach_technology_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let library = match named_required_string(arguments, "library") {
            Ok(library) => library,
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
        let mut registry = match LibraryTechnologies::load(active) {
            Ok(registry) => registry,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let cleared = match registry.clear(&library) {
            Ok(cleared) => cleared,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        // Idempotent: a library with no assignment succeeds unchanged
        // and writes nothing (no registry file is created either).
        if cleared.is_some()
            && let Err(error) = LibraryTechnologies::save(active, &registry)
        {
            return error_response(id, -32001, &error.to_string());
        }
        tool_result(
            id,
            &format!(
                "{{\"library\":{},\"technology\":null}}",
                json_string(&library)
            ),
        )
    }

    /// `library.attachedTechnology`: the technology assigned to the
    /// project library `library` in the per-library assignment
    /// registry ([`icstudio_project::LibraryTechnologies`],
    /// `.icstudio/library-technology.json`), as
    /// `{"library":"<library>","technology":<name|null>,"exists":<bool>}`.
    ///
    /// A missing or wrong-typed `library` is an invalid parameter
    /// (`-32602` naming the field), checked before the active-project
    /// requirement (`-32003`). The library is validated against the
    /// authoritative snapshot: an unknown library is the project
    /// model's `library '<library>' does not exist` as a `-32001`, as
    /// are a malformed registry and any store failure (with their
    /// wording verbatim). `technology` is the assigned name, or `null`
    /// when the library has no assignment; `exists` is whether the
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
        let registry = match LibraryTechnologies::load(active) {
            Ok(registry) => registry,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let technology = registry.get(&library).map(str::to_string);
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
            &format!(
                "{{\"library\":{},\"technology\":{technology_json},\"exists\":{exists}}}",
                json_string(&library)
            ),
        )
    }
}
