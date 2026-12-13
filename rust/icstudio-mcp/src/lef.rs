//! LEF tools: bounded inspection and emission of a standalone LEF library.
//!
//! `lef.inspect` reads and parses a project-relative LEF file and returns
//! the same bounded summary as the CLI `lef inspect` (each list capped at
//! [`MAX_LEF_SUMMARY_ENTRIES`] entries, counts always exact).
//! `lef.technology` is the read-only conversion surface mirroring the CLI
//! `lef technology`: it converts the parsed library in memory to the local
//! `lefdef` [`icstudio_project::Technology`] view (not the canonical
//! `icstudio_pdk::Technology`) and returns the same bounded JSON, storing
//! and attaching nothing.
//! `lef.emit` reads and parses the input, serializes it with
//! [`icstudio_project::write_lef`] fully before writing anything, then
//! creates parent directories and truncates/replaces the destination,
//! mirroring the CLI `lef emit` semantics. There is deliberately no
//! project technology attachment here, mirroring the CLI: nothing is
//! stored in a project, only the named file is read or written.

use std::path::{Component, Path};

use icstudio_platform::json::JsonValue;
use icstudio_project::{LefLibrary, Technology, parse_lef, write_lef};

use crate::tools::{json_string, optional_string, required_string, tool_result};
use crate::{McpServer, error_response};

/// Maximum entries listed by one bounded LEF inspect summary (the CLI
/// `MAX_SUMMARY_ENTRIES` cap).
pub(crate) const MAX_LEF_SUMMARY_ENTRIES: usize = 64;

/// Validates a `lef.inspect` / `lef.technology` `path`, a `lef.emit`
/// `path` / `output`, and a `technology.import` / `technology.update`
/// `path` / `technology.export` `output` argument (see `technology.rs`): a
/// non-empty path relative to
/// the active project, with no
/// `..` component escaping it. Mirrors `validate_layout_path` in
/// `layout.rs`.
pub(crate) fn validate_lef_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("lef path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "lef path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "lef path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "lef path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "lef path '{value}' must name a file under the active project"
        ));
    }
    Ok(())
}

/// Reads and parses a standalone LEF library file under `active`, naming
/// failures as the CLI does (`cannot read lef library '<path>': ...` /
/// `invalid lef library '<path>': ...`). The complete message is returned
/// for the caller, which reports it as the `-32001` message; nothing has
/// been written when this helper fails.
pub(crate) fn load_lef_library(active: &Path, path: &str) -> Result<LefLibrary, String> {
    let file = active.join(Path::new(path));
    let text = std::fs::read_to_string(&file)
        .map_err(|error| format!("cannot read lef library '{path}': {error}"))?;
    parse_lef(&text).map_err(|error| format!("invalid lef library '{path}': {error}"))
}

/// Bounded LEF inspect JSON, the same shape as the CLI `lef inspect`
/// summary: `{"version":string|null,"busbitchars":...,"dividerchar":...,
/// "dbuPerMicron":int,"layerCount":int,
/// "layers":[{"name":...,"type":"ROUTING"|"CUT"|"MASTERSLICE"}...],
/// "viaCount":int,"vias":[name...],"macroCount":int,
/// "macros":[{"name":...,"class":string|null,"size":[w,h]|null,
/// "site":string|null,"obsCount":int}...]}` where `type` is the LEF
/// keyword from [`icstudio_project::LefLayerType::as_str`]. Lists are
/// capped at [`MAX_LEF_SUMMARY_ENTRIES`] entries; the counts are always
/// exact, so truncation is visible by comparing a count with its list
/// length.
pub(crate) fn lef_summary_json(library: &LefLibrary) -> String {
    let layers = library
        .layers
        .iter()
        .take(MAX_LEF_SUMMARY_ENTRIES)
        .map(|layer| {
            format!(
                "{{\"name\":{},\"type\":{}}}",
                json_string(&layer.name),
                json_string(layer.layer_type.as_str())
            )
        })
        .collect::<Vec<_>>();
    let vias = library
        .vias
        .iter()
        .take(MAX_LEF_SUMMARY_ENTRIES)
        .map(|via| json_string(&via.name))
        .collect::<Vec<_>>();
    let macros = library
        .macros
        .iter()
        .take(MAX_LEF_SUMMARY_ENTRIES)
        .map(|mac| {
            let size = match mac.size {
                Some((width, height)) => {
                    format!("[{},{}]", lef_json_number(width), lef_json_number(height))
                }
                None => "null".to_string(),
            };
            format!(
                "{{\"name\":{},\"class\":{},\"size\":{size},\"site\":{},\"obsCount\":{}}}",
                json_string(&mac.name),
                lef_optional_string_json(mac.class.as_deref()),
                lef_optional_string_json(mac.site.as_deref()),
                mac.obs.len()
            )
        })
        .collect::<Vec<_>>();
    format!(
        "{{\"version\":{},\"busbitchars\":{},\"dividerchar\":{},\"dbuPerMicron\":{},\
\"layerCount\":{},\"layers\":[{}],\"viaCount\":{},\"vias\":[{}],\"macroCount\":{},\
\"macros\":[{}]}}",
        lef_optional_string_json(library.version.as_deref()),
        json_string(&library.busbitchars),
        json_string(&library.dividerchar),
        library.dbu_per_micron,
        library.layers.len(),
        layers.join(","),
        library.vias.len(),
        vias.join(","),
        library.macros.len(),
        macros.join(",")
    )
}

/// Bounded LEF technology JSON, the same shape as the CLI
/// `lef technology` output: `{"name":...,"dbuPerMicron":int,
/// "layerCount":int,"layers":[{"name":...,"purpose":"drawing"|"cut",
/// "gdsLayer":int,"gdsDatatype":int,"type":"ROUTING"|"CUT"}...]}` where
/// `type` is the LEF keyword from [`icstudio_project::LefLayerType::as_str`]
/// and the view is the local `lefdef` [`Technology`] built by
/// [`LefLibrary::to_technology`] (not `icstudio_pdk::Technology`): routing
/// layers carry purpose `"drawing"`, cut layers `"cut"`, `MASTERSLICE`
/// layers never appear (excluded by `to_technology`), and included layers
/// are numbered in LEF file order. The `layers` list is capped at
/// [`MAX_LEF_SUMMARY_ENTRIES`] entries; `layerCount` is always the exact
/// included-layer count, so truncation is visible by comparing a count
/// with its list length.
fn lef_technology_json(technology: &Technology) -> String {
    let layers = technology
        .layers
        .iter()
        .take(MAX_LEF_SUMMARY_ENTRIES)
        .map(|layer| {
            format!(
                "{{\"name\":{},\"purpose\":{},\"gdsLayer\":{},\"gdsDatatype\":{},\"type\":{}}}",
                json_string(&layer.name),
                json_string(&layer.purpose),
                layer.gds_layer,
                layer.gds_datatype,
                json_string(layer.layer_type.as_str())
            )
        })
        .collect::<Vec<_>>();
    format!(
        "{{\"name\":{},\"dbuPerMicron\":{},\"layerCount\":{},\"layers\":[{}]}}",
        json_string(&technology.name),
        technology.dbu_per_micron,
        technology.layers.len(),
        layers.join(",")
    )
}

/// A LEF optional string as a JSON string, or `null` when absent.
fn lef_optional_string_json(value: Option<&str>) -> String {
    value.map(json_string).unwrap_or_else(|| "null".to_string())
}

/// A finite `f64` as JSON number text, matching the CLI summary.
fn lef_json_number(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

impl McpServer {
    /// `lef.inspect`: bounded summary of a project-relative LEF library,
    /// the same JSON shape the CLI `lef inspect` prints.
    ///
    /// Absolute paths and any `..` component are invalid parameters
    /// (`-32602`), as are missing or mistyped `path` fields. With no
    /// active project the tool reports `-32003`. A missing file
    /// (`cannot read lef library '<path>': ...`) and malformed LEF
    /// (`invalid lef library '<path>': ...`) are execution failures
    /// (`-32001`). Nothing is written.
    pub(crate) fn lef_inspect_tool(&self, id: &str, arguments: &JsonValue) -> String {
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
        match load_lef_library(active, &path) {
            Ok(library) => tool_result(id, &lef_summary_json(&library)),
            Err(message) => error_response(id, -32001, &message),
        }
    }

    /// `lef.technology`: read-only conversion of a project-relative LEF
    /// library to the local `lefdef` [`Technology`] view, mirroring the
    /// CLI `lef technology` semantics.
    ///
    /// Absolute paths and any `..` component are invalid parameters
    /// (`-32602`), as are missing or mistyped `path` fields, a mistyped
    /// `name`, and an empty `name` (the CLI's
    /// `lef technology --name requires a non-empty value` usage error).
    /// `name` is optional and defaults to `"lef"`. With no active project
    /// the tool reports `-32003`, after parameter validation as in the
    /// neighbouring LEF tools. A missing file
    /// (`cannot read lef library '<path>': ...`) and malformed LEF
    /// (`invalid lef library '<path>': ...`) are execution failures
    /// (`-32001`).
    ///
    /// The conversion is [`LefLibrary::to_technology`] over the local
    /// `lefdef` [`Technology`] view -- deliberately not
    /// `icstudio_pdk::Technology`, which `icstudio-project` cannot import
    /// without a cycle -- and is read-only: nothing is stored in or
    /// attached to the project, and no file is written. The result is the
    /// CLI-identical bounded JSON (`name`, `dbuPerMicron`, exact
    /// `layerCount`, and at most [`MAX_LEF_SUMMARY_ENTRIES`] layers).
    pub(crate) fn lef_technology_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_lef_path(&path) {
            return error_response(id, -32602, &message);
        }
        let name = match optional_string(arguments, "name") {
            Ok(Some(name)) if name.is_empty() => {
                return error_response(
                    id,
                    -32602,
                    "lef technology --name requires a non-empty value",
                );
            }
            Ok(Some(name)) => name,
            Ok(None) => "lef".to_string(),
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match load_lef_library(active, &path) {
            Ok(library) => {
                let technology = library.to_technology(name);
                tool_result(id, &lef_technology_json(&technology))
            }
            Err(message) => error_response(id, -32001, &message),
        }
    }

    /// `lef.emit`: serialize a project-relative LEF library to another
    /// project-relative file, mirroring the CLI `lef emit` semantics.
    ///
    /// Absolute paths and any `..` component in either `path` or
    /// `output` are invalid parameters (`-32602`), as are missing or
    /// mistyped fields. With no active project the tool reports
    /// `-32003`. A missing file (`cannot read lef library '<path>':
    /// ...`), malformed LEF (`invalid lef library '<path>': ...`), a
    /// serialization failure (`cannot emit lef library '<path>': ...`),
    /// and write failures (`cannot write lef library '<output>': ...`)
    /// are execution failures (`-32001`). Serialization happens fully
    /// before anything is written, so those failures write nothing.
    /// Parent directories are created when needed and an existing
    /// destination is truncated and replaced via `std::fs::write` (the
    /// CLI `lef emit` / `layout export` overwrite policy). The
    /// structured result is `{output, bytes, layers, vias, macros}`
    /// mirroring the CLI emit summary: `output` echoed as given,
    /// `bytes` the written text length, and the exact counts.
    pub(crate) fn lef_emit_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let path = match required_string(arguments, "path") {
            Ok(path) => path,
            Err(message) => return error_response(id, -32602, &message),
        };
        let output = match required_string(arguments, "output") {
            Ok(output) => output,
            Err(message) => return error_response(id, -32602, &message),
        };
        if let Err(message) = validate_lef_path(&path) {
            return error_response(id, -32602, &message);
        }
        if let Err(message) = validate_lef_path(&output) {
            return error_response(id, -32602, &message);
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let library = match load_lef_library(active, &path) {
            Ok(library) => library,
            Err(message) => return error_response(id, -32001, &message),
        };
        // Serialize fully before writing anything, as the CLI does, so a
        // serialization failure leaves the destination untouched.
        let text = match write_lef(&library) {
            Ok(text) => text,
            Err(error) => {
                return error_response(
                    id,
                    -32001,
                    &format!("cannot emit lef library '{path}': {error}"),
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
                "{{\"output\":{},\"bytes\":{},\"layers\":{},\"vias\":{},\"macros\":{}}}",
                json_string(&output),
                text.len(),
                library.layers.len(),
                library.vias.len(),
                library.macros.len()
            ),
        )
    }
}
