//! Stored-technology tools: `technology.import`, `technology.update`,
//! `technology.list`, `technology.show`, `technology.attached`, and
//! `technology.export` over the [`icstudio_project::TechnologyStore`] of
//! the active project, mirroring the CLI
//! `technology import|update|list|show|export` semantics and shapes.
//! `technology.attached` additionally reads the workspace-session
//! attachment record the GUI persists (see its handler documentation).
//!
//! Bounds (mirroring the store documentation): this is storage only.
//! Nothing attaches a stored technology to any library or cell yet.
//! Storing is create-only at revision 1
//! ([`icstudio_project::TechnologyStore::save_new`] refuses to clobber an
//! existing technology); `technology.update` replaces a stored technology
//! only through the revision-checked
//! [`icstudio_project::TechnologyStore::save_at`]. There is no journal for
//! technologies: publishing renames the `.lef` file first and the `.rev`
//! sidecar second, so a crash between the two renames can leave the pair
//! inconsistent -- the new library with the old revision. The stored
//! bytes are the canonical [`icstudio_project::write_lef`] re-emission of
//! the parsed library, not the original file text the library was parsed
//! from.

use std::path::Path;

use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{TechnologyStore, write_lef};

use crate::lef::{lef_summary_json, load_lef_library, validate_lef_path};
use crate::tools::{json_string, required_string, required_u64, tool_result};
use crate::{McpServer, error_response};

/// The stored-technology name recorded as attached in the workspace
/// session of `active`, read from `<active>/.icstudio/workspace.json`
/// (`attachedTechnology`).
///
/// This is the single extraction shared by `technology.attached` and
/// the `layout.import` DEF fallback (`layout.rs`): both must mirror
/// the GUI field semantics exactly, so neither invents its own
/// malformed-workspace handling. `None` when the workspace file is
/// missing, or its `attachedTechnology` key is absent, null, or an
/// empty/whitespace-only string; a non-blank name is returned
/// verbatim. Only that key is extracted (no `schemaVersion`/dock
/// validation). A file that cannot be read (other than not-found),
/// is not valid JSON, is not a JSON object, or carries a non-string
/// `attachedTechnology` is an `Err` carrying the workspace loader's
/// wording (`cannot read '<path>': ...`, `<path>: invalid workspace
/// JSON: ...`, `<path>: workspace is not an object`,
/// `<path>: attachedTechnology is not a string`); callers report it
/// as `-32001`.
pub(crate) fn attached_technology_name(active: &Path) -> Result<Option<String>, String> {
    let path = active.join(".icstudio").join("workspace.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!("cannot read '{}': {error}", path.display()));
        }
    };
    let value = match parse(&text) {
        Ok(value) => value,
        Err(error) => {
            return Err(format!(
                "{}: invalid workspace JSON: {error}",
                path.display()
            ));
        }
    };
    if !matches!(value, JsonValue::Object(_)) {
        return Err(format!("{}: workspace is not an object", path.display()));
    }
    // Absent or null predates the attached-technology session field
    // and loads as "nothing attached"; an empty/whitespace string
    // loads as `None`, and a present non-string is corrupt -- exactly
    // the GUI `WorkspaceFile::parse` discipline for this key.
    match value.get("attachedTechnology") {
        None | Some(JsonValue::Null) => Ok(None),
        Some(other) => match other.as_str() {
            Some(text) if !text.trim().is_empty() => Ok(Some(text.to_string())),
            Some(_) => Ok(None),
            None => Err(format!(
                "{}: attachedTechnology is not a string",
                path.display()
            )),
        },
    }
}

impl McpServer {
    /// `technology.list`: the sorted names of the technologies stored
    /// under the active project (`.icstudio/technology/<name>.lef`),
    /// mirroring the CLI `technology list` shape
    /// `{"technologies":[{"name":...},...]}`.
    ///
    /// Storage only: listing attaches nothing (see the module
    /// documentation). With no active project the tool reports `-32003`;
    /// a store failure is an execution failure (`-32001`). Nothing is
    /// written.
    pub(crate) fn technology_list_tool(&self, id: &str, _arguments: &JsonValue) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match TechnologyStore::list(active) {
            Ok(names) => {
                let entries = names
                    .iter()
                    .map(|name| format!("{{\"name\":{}}}", json_string(name)))
                    .collect::<Vec<_>>();
                tool_result(id, &format!("{{\"technologies\":[{}]}}", entries.join(",")))
            }
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `technology.show`: the same bounded summary as `lef.inspect` for
    /// the stored technology `name`, mirroring the CLI `technology show`.
    ///
    /// A missing or wrong-typed `name` is an invalid parameter (`-32602`).
    /// With no active project the tool reports `-32003`. An unknown name
    /// is the store's named `unknown technology '<name>'` execution
    /// failure (`-32001`), as are an invalid name and a stored file that
    /// no longer parses. Nothing is written.
    pub(crate) fn technology_show_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match TechnologyStore::open(active, &name) {
            Ok(library) => tool_result(id, &lef_summary_json(&library)),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `technology.attached`: the stored-technology name recorded as
    /// attached for the active project's workspace session, read from
    /// `<active project>/.icstudio/workspace.json`
    /// (`attachedTechnology`), the session file the GUI workbench
    /// persists beside the project.
    ///
    /// Session state only, mirroring the workspace file's own bound: this
    /// is a project/workspace-session attachment record only. It is NOT a
    /// per-library or per-cell attachment and it never enters the
    /// authoritative project model -- it only records which stored
    /// technology the user attached in the workbench session (the one
    /// consumer is the `layout.import` DEF fallback, which reads the
    /// same record through `attached_technology_name` without
    /// persisting it anywhere). The result is always the uniform shape
    /// `{attached, exists}`: `attached` is the recorded name, or `null`
    /// when nothing is attached, and `exists` is whether
    /// [`TechnologyStore::list`] contains that name (`false` when nothing
    /// is attached, and `false` -- still a success, the GUI's
    /// attached/(missing) indicator analogue -- when the named
    /// technology is no longer stored on disk).
    ///
    /// With no active project the tool reports `-32003`. A missing
    /// workspace file is a successful `{attached:null, exists:false}`:
    /// no file means no session ever attached anything. Only the
    /// `attachedTechnology` key is extracted (the dock layout and the
    /// other session fields are not validated here, so this tool never
    /// re-implements the GUI workspace parser), with the GUI field
    /// semantics mirrored exactly: an absent or null key, or an
    /// empty/whitespace-only string, loads as `null` (nothing
    /// attached), and a non-blank name is reported verbatim. A workspace
    /// file that cannot be read (other than not-found), is not valid
    /// JSON, is not a JSON object, or carries a non-string
    /// `attachedTechnology` is a `-32001` execution failure named as the
    /// workspace loader names it (`cannot read '<path>': ...`,
    /// `<path>: invalid workspace JSON: ...`, and
    /// `<path>: attachedTechnology is not a string`); a store-listing
    /// failure is likewise `-32001` with the store's own wording.
    /// Nothing is written.
    pub(crate) fn technology_attached_tool(&self, id: &str, _arguments: &JsonValue) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Extraction is shared with the `layout.import` DEF fallback
        // via `attached_technology_name`, so both report the same
        // named `-32001` for exactly the same malformed files.
        let attached = match attached_technology_name(active) {
            Ok(attached) => attached,
            Err(message) => return error_response(id, -32001, &message),
        };
        let Some(name) = attached else {
            return tool_result(id, "{\"attached\":null,\"exists\":false}");
        };
        match TechnologyStore::list(active) {
            Ok(names) => tool_result(
                id,
                &format!(
                    "{{\"attached\":{},\"exists\":{}}}",
                    json_string(&name),
                    names.contains(&name)
                ),
            ),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `technology.import`: read and parse a project-relative LEF library
    /// and store it as a new technology `name`, mirroring the CLI
    /// `technology import` semantics.
    ///
    /// Storage only (see the module documentation): the technology is not
    /// attached to any library or cell, storing is create-only at
    /// revision 1, and the stored bytes are the canonical [`write_lef`]
    /// re-emission.
    ///
    /// Missing or wrong-typed `name`/`path` fields and an absolute or
    /// `..`-escaping `path` are invalid parameters (`-32602`). With no
    /// active project the tool reports `-32003`. The input is read and
    /// parsed first -- a missing file (`cannot read lef library
    /// '<path>': ...`) and malformed LEF (`invalid lef library
    /// '<path>': ...`) are execution failures (`-32001`) -- so a failed
    /// import stores nothing; the store then refuses a clobber
    /// (`technology '<name>' already exists`) and an invalid name with
    /// named `-32001` errors, again writing nothing. On success the
    /// structured result is the CLI import summary
    /// `{name, layers, vias, macros, dbuPerMicron}` with the exact counts
    /// of the stored library.
    pub(crate) fn technology_import_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_lef_path(&path) {
            return error_response(id, -32602, &message);
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Read and parse first, so a missing or malformed input (and a
        // duplicate name, refused by the store) stores nothing.
        let library = match load_lef_library(active, &path) {
            Ok(library) => library,
            Err(message) => return error_response(id, -32001, &message),
        };
        if let Err(error) = TechnologyStore::save_new(active, &name, &library) {
            return error_response(id, -32001, &error.to_string());
        }
        tool_result(
            id,
            &format!(
                "{{\"name\":{},\"layers\":{},\"vias\":{},\"macros\":{},\"dbuPerMicron\":{}}}",
                json_string(&name),
                library.layers.len(),
                library.vias.len(),
                library.macros.len(),
                library.dbu_per_micron
            ),
        )
    }

    /// `technology.update`: read and parse a project-relative LEF library
    /// and replace the stored technology `name`, mirroring the CLI
    /// `technology update` semantics.
    ///
    /// Storage only (see the module documentation): the technology is not
    /// attached to any library or cell, the replacement is
    /// revision-checked through
    /// [`TechnologyStore::save_at`], and the stored bytes are the canonical
    /// [`write_lef`] re-emission. There is no journal for technologies:
    /// publishing renames the `.lef` file first and the `.rev` sidecar
    /// second (both staged and synced beforehand), so a crash between the
    /// two renames can leave the pair inconsistent -- the new library
    /// with the old revision.
    ///
    /// Missing or wrong-typed `name`/`path`/`expectedRevision` fields --
    /// including a non-integer, float, or negative `expectedRevision`,
    /// which must be a non-negative integer -- and an absolute or
    /// `..`-escaping `path` are invalid parameters (`-32602`). With no
    /// active project the tool reports `-32003`. The input is read and
    /// parsed first, before any store access -- a missing file (`cannot
    /// read lef library '<path>': ...`) and malformed LEF (`invalid lef
    /// library '<path>': ...`) are execution failures (`-32001`) -- so a
    /// failed update leaves the stored technology unchanged. The store
    /// then refuses an unknown name with its named `unknown technology
    /// '<name>'` error and a stale expectation with the store's
    /// `revision conflict: expected N, current M` wording verbatim, both
    /// `-32001` and both writing nothing; expected revision 0 is never
    /// valid for an update (a stored technology is at revision >= 1, so
    /// 0 conflicts against the current revision). On success the
    /// structured result is the CLI update summary
    /// `{name, revision, layers, vias, macros, dbuPerMicron}`: `revision`
    /// is the new revision (`expectedRevision + 1`) and the counts are
    /// the exact counts of the stored library.
    pub(crate) fn technology_update_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        let expected_revision = match required_u64(arguments, "expectedRevision") {
            Ok(revision) => revision,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_lef_path(&path) {
            return error_response(id, -32602, &message);
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Read and parse first, before any store access, so a missing or
        // malformed input leaves the stored technology unchanged.
        let library = match load_lef_library(active, &path) {
            Ok(library) => library,
            Err(message) => return error_response(id, -32001, &message),
        };
        let revision = match TechnologyStore::save_at(active, &name, expected_revision, &library) {
            Ok(revision) => revision,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        tool_result(
            id,
            &format!(
                "{{\"name\":{},\"revision\":{},\"layers\":{},\"vias\":{},\"macros\":{},\"dbuPerMicron\":{}}}",
                json_string(&name),
                revision,
                library.layers.len(),
                library.vias.len(),
                library.macros.len(),
                library.dbu_per_micron
            ),
        )
    }

    /// `technology.export`: open the stored technology `name`, serialize
    /// it with [`write_lef`], and write it to a project-relative
    /// `output`, mirroring the CLI `technology export` semantics.
    ///
    /// Missing or wrong-typed `name`/`output` fields and an absolute or
    /// `..`-escaping `output` are invalid parameters (`-32602`). With no
    /// active project the tool reports `-32003`. An unknown name is the
    /// store's named `unknown technology '<name>'` execution failure
    /// (`-32001`) and writes nothing; serialization
    /// (`cannot emit lef library '<name>': ...`) happens fully before
    /// anything is written, and write failures are `cannot write lef
    /// library '<output>': ...` (`-32001`). Parent directories are
    /// created when needed and an existing destination is truncated and
    /// replaced via `std::fs::write`, as in `lef.emit`. The stored
    /// technology itself is not modified or attached anywhere (storage
    /// only). The structured result is the CLI export
    /// summary `{name, output, bytes, layers, vias, macros}`: `output`
    /// echoed as given, `bytes` the written text length, and the exact
    /// counts of the stored library.
    pub(crate) fn technology_export_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let name = match required_string(arguments, "name") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let output = match required_string(arguments, "output") {
            Ok(output) => output,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_lef_path(&output) {
            return error_response(id, -32602, &message);
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Same named error as `technology.show` for an unknown
        // technology (nothing is written on that path).
        let library = match TechnologyStore::open(active, &name) {
            Ok(library) => library,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        // Serialize fully before writing anything, as the CLI does, so a
        // serialization failure leaves the destination untouched.
        let text = match write_lef(&library) {
            Ok(text) => text,
            Err(error) => {
                return error_response(
                    id,
                    -32001,
                    &format!("cannot emit lef library '{name}': {error}"),
                );
            }
        };
        let destination = active.join(Path::new(&output));
        if let Some(parent) = destination.parent()
            && !parent.as_os_str().is_empty()
            && let Err(error) = std::fs::create_dir_all(parent)
        {
            return error_response(
                id,
                -32001,
                &format!("cannot write lef library '{output}': {error}"),
            );
        }
        if let Err(error) = std::fs::write(&destination, &text) {
            return error_response(
                id,
                -32001,
                &format!("cannot write lef library '{output}': {error}"),
            );
        }
        tool_result(
            id,
            &format!(
                "{{\"name\":{},\"output\":{},\"bytes\":{},\"layers\":{},\"vias\":{},\"macros\":{}}}",
                json_string(&name),
                json_string(&output),
                text.len(),
                library.layers.len(),
                library.vias.len(),
                library.macros.len()
            ),
        )
    }
}
