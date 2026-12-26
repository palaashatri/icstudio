//! Bounded PEX job access: run identity, summary rendering, persisted
//! reports, back-annotated SPICE text, and the resource helpers shared by the
//! MCP gateway and the `pex.run` tool.
//!
//! Full reports live under `<activeProject>/.icstudio/pex/<runId>/report.json`
//! and, when a schematic is given, the back-annotated canonical SPICE text is
//! written next to it as `backannotated.spice`. The run id is the 16-hex
//! FNV-1a-64 digest of the stored GDSII bytes, the deck text, and (when given)
//! the canonical serialized schematic bytes. Every read surface is bounded:
//! the summary carries at most [`MAX_NETS`] per-net entries.

use std::path::{Path, PathBuf};

use icstudio_netlist::SpiceWriter;
use icstudio_pex::{PexResult, back_annotate};
use icstudio_platform::json::{self, JsonValue, escape};
use icstudio_project::LayoutStore;
use icstudio_schematic::{SchematicCodec, SchematicStore};
use icstudio_spice::schematic_library;

use crate::results::valid_run_id;
use crate::tools::{optional_bool, optional_string, required_string, tool_result};
use crate::{McpServer, error_response, text_resource};

/// Maximum per-net entries in one bounded summary.
pub(crate) const MAX_NETS: usize = icstudio_pex::MAX_SUMMARY_NETS;
/// Maximum number of individual PEX resources listed by `resources/list`.
pub(crate) const MAX_LISTED_RUNS: usize = 64;
/// File name of a persisted full report.
pub(crate) const REPORT_FILE: &str = "report.json";
/// File name of the persisted back-annotated SPICE text.
pub(crate) const ANNOTATED_FILE: &str = "backannotated.spice";

/// PEX report directory of a project root.
pub(crate) fn pex_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("pex")
}

/// Deterministic run id: the FNV-1a-64 digest of layout bytes, deck text, and
/// optional schematic bytes, as 16 lowercase hex digits.
pub(crate) fn run_identity(
    layout_bytes: &[u8],
    deck: &str,
    schematic_bytes: Option<&[u8]>,
) -> String {
    let mut input = Vec::with_capacity(
        layout_bytes.len() + deck.len() + schematic_bytes.map_or(0, <[u8]>::len),
    );
    input.extend_from_slice(layout_bytes);
    input.extend_from_slice(deck.as_bytes());
    if let Some(bytes) = schematic_bytes {
        input.extend_from_slice(bytes);
    }
    icstudio_platform::evidence::fnv1a64(&input)
}

/// Sorted run ids with a persisted report; a missing directory is empty.
pub(crate) fn list_runs(project: &Path) -> std::io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(pex_root(project)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut runs = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || !entry.path().join(REPORT_FILE).is_file() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str() {
            runs.push(name.to_string());
        }
    }
    runs.sort();
    Ok(runs)
}

/// JSON body of the `icstudio://pex` index resource.
pub(crate) fn index_json(runs: &[String]) -> String {
    let entries = runs
        .iter()
        .map(|run| format!("\"{}\"", escape(run)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"runIds\":[{entries}]}}")
}

/// Bounded summary of a live extraction.
pub(crate) fn summary_json(result: &PexResult) -> String {
    result.summary_json_with(MAX_NETS)
}

/// Re-renders a persisted full report as the same bounded summary.
pub(crate) fn bounded_report_json(text: &str) -> Result<String, String> {
    let report = json::parse(text).map_err(|error| error.0)?;
    let layout = report
        .get("layout")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "PEX report is missing 'layout'".to_string())?;
    let nets = report
        .get("nets")
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| "PEX report is missing 'nets'".to_string())?;
    let total_resistance = report
        .get("totalResistance")
        .ok_or_else(|| "PEX report is missing 'totalResistance'".to_string())?;
    let total_ground = report
        .get("totalGroundCapacitance")
        .ok_or_else(|| "PEX report is missing 'totalGroundCapacitance'".to_string())?;
    let total_coupling = report
        .get("totalCoupling")
        .ok_or_else(|| "PEX report is missing 'totalCoupling'".to_string())?;
    let per_net = report
        .get("perNet")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| "PEX report is missing 'perNet'".to_string())?;
    let entries = per_net
        .iter()
        .take(MAX_NETS)
        .map(|entry| -> Result<String, String> {
            let net = entry
                .get("net")
                .ok_or_else(|| "PEX report net is missing 'net'".to_string())?;
            let resistance = entry
                .get("resistance")
                .ok_or_else(|| "PEX report net is missing 'resistance'".to_string())?;
            let ground = entry
                .get("groundCapacitance")
                .ok_or_else(|| "PEX report net is missing 'groundCapacitance'".to_string())?;
            let coupling = entry
                .get("couplingCount")
                .ok_or_else(|| "PEX report net is missing 'couplingCount'".to_string())?;
            Ok(format!(
                "{{\"net\":{},\"resistance\":{},\"groundCapacitance\":{},\"couplingCount\":{}}}",
                render(net),
                render(resistance),
                render(ground),
                render(coupling)
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(format!(
        "{{\"layout\":\"{}\",\"nets\":{nets},\"totalResistance\":{},\
\"totalGroundCapacitance\":{},\"totalCoupling\":{},\"perNet\":[{}]}}",
        escape(layout),
        render(total_resistance),
        render(total_ground),
        render(total_coupling),
        entries.join(",")
    ))
}

/// Compact JSON rendering of a parsed value (objects keep their order).
fn render(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(flag) => flag.to_string(),
        JsonValue::Number(raw) => raw.clone(),
        JsonValue::String(text) => format!("\"{}\"", escape(text)),
        JsonValue::Array(items) => format!(
            "[{}]",
            items.iter().map(render).collect::<Vec<_>>().join(",")
        ),
        JsonValue::Object(members) => format!(
            "{{{}}}",
            members
                .iter()
                .map(|(key, value)| format!("\"{}\":{}", escape(key), render(value)))
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

impl McpServer {
    /// `pex.run`: extract the stored layout, optionally back-annotate a
    /// stored schematic, optionally persist the full report and SPICE text.
    pub(crate) fn pex_run_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout_name = match required_string(arguments, "layout") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let deck_text = match required_string(arguments, "rules") {
            Ok(text) => text,
            Err(message) => return error_response(id, -32602, &message),
        };
        let schematic_name = match optional_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let persist = match optional_bool(arguments, "persist") {
            Ok(persist) => persist,
            Err(message) => return error_response(id, -32602, &message),
        };
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let (layout, layout_bytes) = match LayoutStore::read(active, &layout_name) {
            Ok(layout) => layout,
            Err(error) => return error_response(id, -32001, &error.to_string()),
        };
        let mut schematic_bytes = None;
        let mut netlist = None;
        if let Some(name) = &schematic_name {
            let schematic = match SchematicStore::open(active, name) {
                Ok(schematic) => schematic,
                Err(error) => return error_response(id, -32001, &error.0),
            };
            let bytes = match SchematicCodec::serialize(&schematic) {
                Ok(text) => text.into_bytes(),
                Err(error) => return error_response(id, -32001, &error.0),
            };
            let library = match schematic_library(active) {
                Ok(library) => library,
                Err(error) => return error_response(id, -32001, &error.0),
            };
            let flattened = match icstudio_schematic::netlist(&schematic, &library) {
                Ok(netlist) => netlist,
                Err(error) => return error_response(id, -32001, &error.0),
            };
            schematic_bytes = Some(bytes);
            netlist = Some(flattened);
        }
        let deck = match icstudio_pex::PexRuleDeck::compile(&deck_text) {
            Ok(deck) => deck,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let result = match icstudio_pex::extract(&layout, &deck) {
            Ok(result) => result,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let mut persisted = None;
        // A cancelled job must not leave a report behind, and a job that
        // starts publishing can no longer be cancelled.
        if !icstudio_geometry::cancel::commit() {
            return error_response(id, -32001, icstudio_geometry::cancel::CANCELLED);
        }
        if persist {
            let run_id = run_identity(&layout_bytes, &deck_text, schematic_bytes.as_deref());
            let directory = pex_root(active).join(&run_id);
            if let Err(error) = std::fs::create_dir_all(&directory) {
                return error_response(id, -32001, &error.to_string());
            }
            if let Err(error) = std::fs::write(directory.join(REPORT_FILE), result.to_json()) {
                return error_response(id, -32001, &error.to_string());
            }
            let spef = icstudio_pex::to_spef(&result);
            if let Err(error) = std::fs::write(directory.join("parasitics.spef"), spef) {
                return error_response(id, -32001, &error.to_string());
            }
            if let Some(netlist) = &netlist {
                let annotated = match back_annotate(netlist, &result) {
                    Ok(annotated) => annotated,
                    Err(error) => return error_response(id, -32001, &error.0),
                };
                let text = match SpiceWriter::canonical_text(&annotated) {
                    Ok(text) => text,
                    Err(error) => return error_response(id, -32001, &error.0),
                };
                if let Err(error) = std::fs::write(directory.join(ANNOTATED_FILE), text) {
                    return error_response(id, -32001, &error.to_string());
                }
            }
            persisted = Some(run_id);
        }
        let mut body = summary_json(&result);
        if let Some(run) = &persisted {
            body.pop();
            body.push_str(&format!(",\"persistedRun\":\"{}\"}}", escape(run)));
        }
        tool_result(id, &body)
    }

    /// `icstudio://pex`: the sorted persisted run ids of the active project.
    pub(crate) fn pex_index(&self, id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match list_runs(active) {
            Ok(runs) => text_resource(id, "icstudio://pex", &index_json(&runs)),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `icstudio://pex/{runId}`: one bounded report read.
    pub(crate) fn pex_resource(&self, id: &str, run_id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let unknown = || error_response(id, -32002, &format!("unknown PEX run: {run_id}"));
        if !valid_run_id(run_id) {
            return unknown();
        }
        let report = pex_root(active).join(run_id).join(REPORT_FILE);
        if !report.is_file() {
            return unknown();
        }
        match std::fs::read_to_string(&report) {
            Ok(text) => match bounded_report_json(&text) {
                Ok(body) => text_resource(id, &format!("icstudio://pex/{run_id}"), &body),
                Err(message) => error_response(id, -32001, &message),
            },
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }
}
