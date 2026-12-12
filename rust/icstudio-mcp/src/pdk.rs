//! PDK pack tool: `pdk.importSymbols` imports generated device symbols
//! for every device in a PDK pack into the active project's symbol store
//! (`.icstudio/symbols/<device>.icsym`) through
//! [`icstudio_schematic::import_device_symbols`], mirroring the CLI
//! `pdk symbols` import semantics. Artifact only: storing a symbol
//! creates or changes no view link and attaches nothing to a library or
//! cell, exactly as `symbol.generate` documents for schematic symbols.
//!
//! Bound: with neither `pdkRegistry` nor `pack` given, the devices come
//! from the built-in `sky130_style` scaffold pack built by
//! [`PdkPack::from_device_package`] over
//! [`DevicePackage::sky130_style`]. That scaffold is clean-room demo
//! data, deliberately not a foundry PDK, and its `qualified` flag is
//! `false`; the fallback therefore imports demo symbols only and must
//! not be read as qualified PDK coverage. A registry pack is discovered
//! and opened through [`PdkPackRegistry`] instead, with the registry's
//! own named errors surfaced verbatim.

use std::collections::BTreeSet;
use std::path::{Component, Path};

use icstudio_pdk::{DevicePackage, PdkPack, PdkPackRegistry};
use icstudio_platform::json::JsonValue;
use icstudio_schematic::import_device_symbols;

use crate::tools::{json_array, json_string, optional_string, tool_result};
use crate::{McpServer, error_response};

/// Validates a `pdk.importSymbols` `pdkRegistry` argument: a non-empty
/// path relative to the active project, with no `..` component escaping
/// it. Mirrors `validate_netlist_path` in `tools.rs` (the `simulate`
/// `netlist` precedent), naming this argument instead.
fn validate_pdk_registry_path(value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("pdkRegistry path must not be empty".to_string());
    }
    let path = Path::new(value);
    if path.is_absolute() {
        return Err(format!(
            "pdkRegistry path '{value}' must be relative to the active project"
        ));
    }
    let mut has_normal = false;
    for component in path.components() {
        match component {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(format!(
                    "pdkRegistry path '{value}' must not contain '..': it escapes the active project"
                ));
            }
            Component::Prefix(_) | Component::RootDir => {
                return Err(format!(
                    "pdkRegistry path '{value}' must be relative to the active project"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "pdkRegistry path '{value}' must name a directory under the active project"
        ));
    }
    Ok(())
}

impl McpServer {
    /// `pdk.importSymbols`: import generated device symbols for every
    /// device of a PDK pack into the active project's symbol store,
    /// mirroring the CLI `pdk symbols` import semantics.
    ///
    /// Artifact only (see the module documentation): the symbols land
    /// in the project symbol store (`.icstudio/symbols/<device>.icsym`)
    /// and nothing is attached to any library or cell.
    ///
    /// Arguments are validated before the active-project check: a
    /// wrong-typed `pdkRegistry` or `pack` (including `null`), an empty
    /// `pack`, and an empty, absolute, or `..`-escaping `pdkRegistry`
    /// path are invalid parameters (`-32602`), checked before `-32003`.
    /// `pdkRegistry` and `pack` are both-or-neither: `pack` without
    /// `pdkRegistry` is a `-32602` naming `pdkRegistry` as required,
    /// `pdkRegistry` without `pack` is a `-32602` naming `pack` as
    /// required, and with neither the unqualified `sky130_style`
    /// scaffold pack (`qualified=false` demo data) is the fallback.
    /// With no active project the tool reports `-32003`.
    ///
    /// With `pdkRegistry` (a directory path relative to the active
    /// project) and `pack` (a registered pack name), the registry is
    /// discovered with [`PdkPackRegistry::discover`] under the active
    /// project and the pack opened with [`PdkPackRegistry::open`]; a
    /// missing registry directory, an invalid pack in the registry, and
    /// an unknown pack name are execution failures (`-32001`) with the
    /// registry/pack wording verbatim, and nothing is written. The
    /// scaffold fallback builds its pack with
    /// [`PdkPack::from_device_package`], whose failures are likewise
    /// `-32001` verbatim.
    ///
    /// The import itself is the core
    /// [`import_device_symbols`] over the pack's devices: every device
    /// is pre-checked before anything is written, so a generation
    /// failure or a conflicting existing symbol aborts the import with
    /// that error verbatim (`-32001`) and nothing written; identical
    /// existing symbols are skipped unchanged. On success the
    /// structured result is `{imported:[...],skipped:[...]}`:
    /// `imported` is the core's newly imported device names in pack
    /// device order, and `skipped` is every input device name not newly
    /// imported (the identical existing symbols), in the same order.
    pub(crate) fn pdk_import_symbols_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let registry_path = match optional_string(arguments, "pdkRegistry") {
            Ok(path) => path,
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'pdkRegistry': {message}; expected a string"),
                );
            }
        };
        let pack_name = match optional_string(arguments, "pack") {
            Ok(name) => name,
            Err(message) => {
                return error_response(
                    id,
                    -32602,
                    &format!("invalid 'pack': {message}; expected a string"),
                );
            }
        };
        if pack_name.as_deref() == Some("") {
            return error_response(id, -32602, "invalid 'pack': 'pack' must not be empty");
        }
        if let Some(path) = &registry_path
            && let Err(message) = validate_pdk_registry_path(path)
        {
            return error_response(id, -32602, &message);
        }
        match (&registry_path, &pack_name) {
            (Some(_), None) => {
                return error_response(
                    id,
                    -32602,
                    "invalid 'pdkRegistry': 'pack' is required when 'pdkRegistry' is given",
                );
            }
            (None, Some(_)) => {
                return error_response(
                    id,
                    -32602,
                    "invalid 'pack': 'pdkRegistry' is required when 'pack' is given",
                );
            }
            _ => {}
        }
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        // Resolve the pack before any import attempt, so a missing
        // registry, an unknown pack, or a scaffold build failure is a
        // named `-32001` with nothing written.
        let pack = match (&registry_path, &pack_name) {
            (Some(path), Some(name)) => {
                let registry_root = active.join(Path::new(path));
                let registry = match PdkPackRegistry::discover(&registry_root) {
                    Ok(registry) => registry,
                    Err(error) => return error_response(id, -32001, &error.to_string()),
                };
                match registry.open(name) {
                    Ok(pack) => pack,
                    Err(error) => return error_response(id, -32001, &error.to_string()),
                }
            }
            _ => match PdkPack::from_device_package(&DevicePackage::sky130_style()) {
                Ok(pack) => pack,
                Err(error) => return error_response(id, -32001, &error.to_string()),
            },
        };
        let imported = match import_device_symbols(&pack.devices, active) {
            Ok(imported) => imported,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let imported_names: BTreeSet<&str> = imported.iter().map(String::as_str).collect();
        let skipped: Vec<String> = pack
            .devices
            .iter()
            .map(|device| device.name.clone())
            .filter(|name| !imported_names.contains(name.as_str()))
            .collect();
        tool_result(
            id,
            &format!(
                "{{\"imported\":{},\"skipped\":{}}}",
                json_array(imported.iter().map(|name| json_string(name))),
                json_array(skipped.iter().map(|name| json_string(name)))
            ),
        )
    }
}
