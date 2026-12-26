//! Bounded LVS job access: run identity, summary rendering, persisted reports,
//! and the resource helpers shared by the MCP gateway and the `lvs.run` tool.
//!
//! Full reports live under `<activeProject>/.icstudio/lvs/<runId>/report.json`.
//! The run id is `<layout>-<schematic>-lvs-<8 hex>` where the hash is FNV-1a-64
//! over the stored GDSII bytes, the canonical serialized schematic bytes, and
//! the deck text. Every read surface is bounded: the summary carries at most
//! [`MAX_MISMATCHES`] mismatch entries.

use std::path::{Path, PathBuf};

use icstudio_lvs::{LvsReport, MAX_SUMMARY_MISMATCHES, RuleDeck};
use icstudio_platform::json::{self, JsonValue, escape};
use icstudio_project::LayoutStore;
use icstudio_schematic::{SchematicCodec, SchematicStore};

use crate::results::valid_run_id;
use crate::tools::{optional_bool, required_string, tool_result};
use crate::{McpServer, error_response, text_resource};
use icstudio_spice::schematic_library;

/// Maximum mismatch entries in one bounded summary.
pub(crate) const MAX_MISMATCHES: usize = MAX_SUMMARY_MISMATCHES;
/// Maximum number of individual LVS resources listed by `resources/list`.
pub(crate) const MAX_LISTED_RUNS: usize = 64;
/// File name of a persisted full report.
pub(crate) const REPORT_FILE: &str = "report.json";

/// LVS report directory of a project root.
pub(crate) fn lvs_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("lvs")
}

/// Deterministic run id: `<layout>-<schematic>-lvs-<8 hex FNV>`.
pub(crate) fn run_identity(
    layout: &str,
    schematic: &str,
    layout_bytes: &[u8],
    schematic_bytes: &[u8],
    deck: &str,
) -> String {
    let mut input = Vec::with_capacity(layout_bytes.len() + schematic_bytes.len() + deck.len());
    input.extend_from_slice(layout_bytes);
    input.extend_from_slice(schematic_bytes);
    input.extend_from_slice(deck.as_bytes());
    let digest = icstudio_platform::evidence::fnv1a64(&input);
    format!("{layout}-{schematic}-lvs-{}", &digest[..8])
}

/// Sorted run ids with a persisted report; a missing directory is empty.
pub(crate) fn list_runs(project: &Path) -> std::io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(lvs_root(project)) {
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

/// JSON body of the `icstudio://lvs` index resource.
pub(crate) fn index_json(runs: &[String]) -> String {
    let entries = runs
        .iter()
        .map(|run| format!("\"{}\"", escape(run)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"runIds\":[{entries}]}}")
}

/// Bounded summary of a live report: counts and the first
/// [`MAX_MISMATCHES`] mismatch entries.
pub(crate) fn summary_json(report: &LvsReport) -> String {
    report.summary_json_with(MAX_MISMATCHES)
}

/// Re-renders a persisted full report as the same bounded summary.
pub(crate) fn bounded_report_json(text: &str) -> Result<String, String> {
    let report = json::parse(text).map_err(|error| error.0)?;
    let layout = report
        .get("layout")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "LVS report is missing 'layout'".to_string())?;
    let schematic = report
        .get("schematic")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "LVS report is missing 'schematic'".to_string())?;
    let matched = match report.get("matched") {
        Some(JsonValue::Bool(value)) => *value,
        _ => return Err("LVS report is missing 'matched'".to_string()),
    };
    let extracted = report
        .get("extractedDevices")
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| "LVS report is missing 'extractedDevices'".to_string())?;
    let matched_devices = report
        .get("matchedDevices")
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| "LVS report is missing 'matchedDevices'".to_string())?;
    let mismatches = report
        .get("mismatches")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| "LVS report is missing 'mismatches'".to_string())?;
    let entries = mismatches
        .iter()
        .take(MAX_MISMATCHES)
        .map(render)
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!(
        "{{\"layout\":\"{}\",\"schematic\":\"{}\",\"matched\":{matched},\
\"extractedDevices\":{extracted},\"matchedDevices\":{matched_devices},\
\"mismatchCount\":{},\"mismatches\":[{entries}]}}",
        escape(layout),
        escape(schematic),
        mismatches.len()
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
    /// `lvs.run`: extract the stored layout, convert the stored schematic, match.
    pub(crate) fn lvs_run_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout_name = match required_string(arguments, "layout") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let schematic_name = match required_string(arguments, "schematic") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let deck_text = match required_string(arguments, "rules") {
            Ok(text) => text,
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
        let schematic = match SchematicStore::open(active, &schematic_name) {
            Ok(schematic) => schematic,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let schematic_bytes = match SchematicCodec::serialize(&schematic) {
            Ok(text) => text.into_bytes(),
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let library = match schematic_library(active) {
            Ok(library) => library,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let netlist = match icstudio_schematic::netlist(&schematic, &library) {
            Ok(netlist) => netlist,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let deck = match RuleDeck::compile(&deck_text) {
            Ok(deck) => deck,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let report = match icstudio_lvs::run(&layout, &netlist, &deck) {
            Ok(report) => report,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let mut persisted = None;
        // A cancelled job must not leave a report behind, and a job that
        // starts publishing can no longer be cancelled.
        if !icstudio_geometry::cancel::commit() {
            return error_response(id, -32001, icstudio_geometry::cancel::CANCELLED);
        }
        if persist {
            let run_id = run_identity(
                &layout_name,
                &schematic_name,
                &layout_bytes,
                &schematic_bytes,
                &deck_text,
            );
            let directory = lvs_root(active).join(&run_id);
            if let Err(error) = std::fs::create_dir_all(&directory) {
                return error_response(id, -32001, &error.to_string());
            }
            if let Err(error) = std::fs::write(directory.join(REPORT_FILE), report.to_json()) {
                return error_response(id, -32001, &error.to_string());
            }
            persisted = Some(run_id);
        }
        let mut body = summary_json(&report);
        if let Some(run) = &persisted {
            body.pop();
            body.push_str(&format!(",\"persistedRun\":\"{}\"}}", escape(run)));
        }
        tool_result(id, &body)
    }

    /// `icstudio://lvs`: the sorted persisted run ids of the active project.
    pub(crate) fn lvs_index(&self, id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match list_runs(active) {
            Ok(runs) => text_resource(id, "icstudio://lvs", &index_json(&runs)),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `icstudio://lvs/{runId}`: one bounded report read.
    pub(crate) fn lvs_resource(&self, id: &str, run_id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let unknown = || error_response(id, -32002, &format!("unknown LVS run: {run_id}"));
        if !valid_run_id(run_id) {
            return unknown();
        }
        let report = lvs_root(active).join(run_id).join(REPORT_FILE);
        if !report.is_file() {
            return unknown();
        }
        match std::fs::read_to_string(&report) {
            Ok(text) => match bounded_report_json(&text) {
                Ok(body) => text_resource(id, &format!("icstudio://lvs/{run_id}"), &body),
                Err(message) => error_response(id, -32001, &message),
            },
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }
}
