//! Bounded DRC job access: run identity, summary rendering, persisted reports,
//! and the resource helpers shared by the MCP gateway and the `drc.run` tool.
//!
//! Full reports live under `<activeProject>/.icstudio/drc/<runId>/report.json`.
//! The run id is `<layout>-drc-<8 hex>` where the hash is FNV-1a-64 over the
//! deck text followed by the stored GDSII bytes. Every read surface is
//! bounded: the summary carries at most [`MAX_VIOLATIONS`] violation entries.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use icstudio_drc::{DrcReport, RuleDeck, Violation};
use icstudio_platform::json::{self, JsonValue, escape};
use icstudio_project::LayoutStore;

use crate::layout::effective_layout_technology_library;
use crate::results::valid_run_id;
use crate::tools::{optional_bool, optional_string, required_string, tool_result};
use crate::{McpServer, error_response, text_resource};

/// Maximum violation entries in one bounded summary.
pub(crate) const MAX_VIOLATIONS: usize = 32;
/// Maximum number of individual DRC resources listed by `resources/list`.
pub(crate) const MAX_LISTED_RUNS: usize = 64;
/// File name of a persisted full report.
pub(crate) const REPORT_FILE: &str = "report.json";

/// DRC report directory of a project root.
pub(crate) fn drc_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("drc")
}

/// Deterministic run id: `<layout>-drc-<8 hex FNV of deck + layout bytes>`.
pub(crate) fn run_identity(layout: &str, deck: &str, layout_bytes: &[u8]) -> String {
    let mut input = Vec::with_capacity(deck.len() + layout_bytes.len());
    input.extend_from_slice(deck.as_bytes());
    input.extend_from_slice(layout_bytes);
    input.extend_from_slice(icstudio_drc::ENGINE_REVISION.as_bytes());
    let digest = icstudio_platform::evidence::fnv1a64(&input);
    format!("{layout}-drc-{}", &digest[..8])
}

/// Sorted run ids with a persisted report; a missing directory is empty.
pub(crate) fn list_runs(project: &Path) -> std::io::Result<Vec<String>> {
    let entries = match std::fs::read_dir(drc_root(project)) {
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

/// JSON body of the `icstudio://drc` index resource.
pub(crate) fn index_json(runs: &[String]) -> String {
    let entries = runs
        .iter()
        .map(|run| format!("\"{}\"", escape(run)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{\"runIds\":[{entries}]}}")
}

/// Bounded summary of a live report: counts, per-rule totals, and the first
/// [`MAX_VIOLATIONS`] violation entries.
pub(crate) fn summary_json(report: &DrcReport) -> String {
    let by_rule = by_rule_json(
        report
            .violations
            .iter()
            .map(|violation| violation.rule.as_str()),
    );
    let violations = report
        .violations
        .iter()
        .take(MAX_VIOLATIONS)
        .map(Violation::to_json)
        .collect::<Vec<_>>()
        .join(",");
    format!(
        "{{\"layout\":\"{}\",\"checkedRules\":{},\"checkedShapes\":{},\"violationCount\":{},\"byRule\":{{{by_rule}}},\"violations\":[{violations}]}}",
        escape(&report.layout),
        report.checked_rules,
        report.checked_shapes,
        report.violations.len()
    )
}

/// Re-renders a persisted full report as the same bounded summary.
pub(crate) fn bounded_report_json(text: &str) -> Result<String, String> {
    let report = json::parse(text).map_err(|error| error.0)?;
    let layout = report
        .get("layout")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| "DRC report is missing 'layout'".to_string())?;
    let checked_rules = report
        .get("checkedRules")
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| "DRC report is missing 'checkedRules'".to_string())?;
    let checked_shapes = report
        .get("checkedShapes")
        .and_then(JsonValue::as_i64)
        .ok_or_else(|| "DRC report is missing 'checkedShapes'".to_string())?;
    let violations = report
        .get("violations")
        .and_then(JsonValue::as_array)
        .ok_or_else(|| "DRC report is missing 'violations'".to_string())?;
    let mut rule_names = Vec::with_capacity(violations.len());
    for violation in violations {
        let rule = violation
            .get("rule")
            .and_then(JsonValue::as_str)
            .ok_or_else(|| "DRC report violation is missing 'rule'".to_string())?;
        rule_names.push(rule);
    }
    let by_rule = by_rule_json(rule_names.iter().copied());
    let entries = violations
        .iter()
        .take(MAX_VIOLATIONS)
        .map(render)
        .collect::<Vec<_>>()
        .join(",");
    Ok(format!(
        "{{\"layout\":\"{}\",\"checkedRules\":{checked_rules},\"checkedShapes\":{checked_shapes},\"violationCount\":{},\"byRule\":{{{by_rule}}},\"violations\":[{entries}]}}",
        escape(layout),
        violations.len()
    ))
}

fn by_rule_json<'a>(rules: impl IntoIterator<Item = &'a str>) -> String {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for rule in rules {
        *counts.entry(rule).or_default() += 1;
    }
    counts
        .iter()
        .map(|(rule, count)| format!("\"{}\":{count}", escape(rule)))
        .collect::<Vec<_>>()
        .join(",")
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
    /// `drc.run`: compile the deck, check the stored layout, optionally persist.
    ///
    /// Exactly one rules source is required (all `-32602`, checked before
    /// the active-project check, as before): an explicit `rules` deck
    /// text, or `rulesFromAttached:true`. `rulesFromAttached` absent or
    /// `false` counts as absent, so neither source reports the legacy
    /// missing-`rules` message `missing JSON string field 'rules'`
    /// (the exact [`required_string`] wording for a missing `rules`
    /// field, reused verbatim for the neither case), and both sources
    /// report a `-32602` naming both fields. An explicit `rules` deck is
    /// used verbatim even when a technology is attached: the attachment
    /// is never consulted on that path.
    ///
    /// With `rulesFromAttached:true` the stored layout is loaded first
    /// (the existing order), then the effective technology's LEF
    /// library for that layout is loaded once through
    /// [`effective_layout_technology_library`] — the same shared
    /// resolver `layout.route` uses: the layout's per-layout sidecar
    /// first, then the per-cell registry assignment for a cell the
    /// layout is linked from, then the per-library registry
    /// assignment for a library the layout is linked from, then the
    /// workspace-attached stored technology, then none (a missing
    /// project snapshot skips the cell and library rungs silently;
    /// see `effective_technology_name` in `layout.rs`). Nothing
    /// attached at any rung is the named
    /// `-32001` `drc.run 'rulesFromAttached' requires an attached
    /// technology`; a corrupt sidecar, an ambiguous cell or library
    /// rung, a
    /// malformed snapshot/view-links/registry/workspace session, or
    /// an effective-but-deleted technology is that helper's named
    /// `-32001` verbatim (for a deleted name, the store's
    /// `unknown technology '<name>'`), with no fallback to a lower
    /// rung.
    /// [`icstudio_project::layout_dbu_per_micron`] then derives the
    /// layout's exact integer DBU-per-micron and
    /// [`icstudio_project::LefLibrary::drc_deck_text`] generates the
    /// deck; both errors are named `-32001`s carrying their
    /// store/generator wording verbatim. The generated deck is a
    /// partial base deck only (see the `lefdef` module documentation,
    /// which is authoritative): `ROUTING` and `CUT` layers emit
    /// width/spacing base rules only (`<layer>.WIDTH` /
    /// `<layer>.SPACE`, LEF `WIDTH`/`SPACING` treated as minima;
    /// `SPACINGTABLE` layers without scalar `SPACING` emit the
    /// table minimum cell), and no enclosure, cross-layer or
    /// contextual rules. The generated
    /// text then flows through the existing compile/run/run-identity
    /// path untouched, so `--persist` hashes it exactly as an explicit
    /// deck. The `lvs.run` and `pex.run` tools are unchanged: there is
    /// no honest generation source for their extraction roles.
    pub(crate) fn drc_run_tool(&self, id: &str, arguments: &JsonValue) -> String {
        let layout_name = match required_string(arguments, "layout") {
            Ok(name) => name,
            Err(message) => return error_response(id, -32602, &message),
        };
        let rules_text = match optional_string(arguments, "rules") {
            Ok(text) => text,
            Err(message) => return error_response(id, -32602, &message),
        };
        let rules_from_attached = match optional_bool(arguments, "rulesFromAttached") {
            Ok(flag) => flag,
            Err(message) => return error_response(id, -32602, &message),
        };
        // Exactly one of `rules` / `rulesFromAttached:true`.
        // `rulesFromAttached` false (or absent) counts as absent, so
        // the neither case below is also the legacy missing-`rules`
        // case and keeps its exact message.
        match (&rules_text, rules_from_attached) {
            (Some(_), true) => {
                return error_response(
                    id,
                    -32602,
                    "drc.run requires exactly one of 'rules' or 'rulesFromAttached'",
                );
            }
            (None, false) => {
                return error_response(id, -32602, "missing JSON string field 'rules'");
            }
            _ => {}
        }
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
        let deck_text = match &rules_text {
            Some(text) => text.clone(),
            None => {
                // `rules_from_attached` is true here: the exactly-one
                // check above left only `(None, true)` for this arm.
                // The layout is already loaded (existing order); the
                // effective library for this layout (per-layout
                // sidecar, else per-cell registry assignment, else
                // per-library registry assignment, else workspace
                // attachment) is loaded once,
                // then the layout's exact DBU-per-micron prefixes the
                // generator.
                let library = match effective_layout_technology_library(active, &layout_name) {
                    Ok(Some(library)) => library,
                    Ok(None) => {
                        return error_response(
                            id,
                            -32001,
                            "drc.run 'rulesFromAttached' requires an attached technology",
                        );
                    }
                    Err(message) => return error_response(id, -32001, &message),
                };
                let dbu_per_micron = match icstudio_project::layout_dbu_per_micron(&layout) {
                    Ok(dbu_per_micron) => dbu_per_micron,
                    Err(error) => return error_response(id, -32001, &error.to_string()),
                };
                match library.drc_deck_text(dbu_per_micron) {
                    Ok(text) => text,
                    Err(error) => return error_response(id, -32001, &error.to_string()),
                }
            }
        };
        let deck = match RuleDeck::compile(&deck_text) {
            Ok(deck) => deck,
            Err(error) => return error_response(id, -32001, &error.0),
        };
        let report = match icstudio_drc::run(&layout, &deck) {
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
            let run_id = run_identity(&layout_name, &deck_text, &layout_bytes);
            let directory = drc_root(active).join(&run_id);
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

    /// `icstudio://drc`: the sorted persisted run ids of the active project.
    pub(crate) fn drc_index(&self, id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        match list_runs(active) {
            Ok(runs) => text_resource(id, "icstudio://drc", &index_json(&runs)),
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }

    /// `icstudio://drc/{runId}`: one bounded report read.
    pub(crate) fn drc_resource(&self, id: &str, run_id: &str) -> String {
        let Some(active) = &self.active_project else {
            return error_response(id, -32003, "ICSTUDIO_ACTIVE_PROJECT is not configured");
        };
        let unknown = || error_response(id, -32002, &format!("unknown DRC run: {run_id}"));
        if !valid_run_id(run_id) {
            return unknown();
        }
        let report = drc_root(active).join(run_id).join(REPORT_FILE);
        if !report.is_file() {
            return unknown();
        }
        match std::fs::read_to_string(&report) {
            Ok(text) => match bounded_report_json(&text) {
                Ok(body) => text_resource(id, &format!("icstudio://drc/{run_id}"), &body),
                Err(message) => error_response(id, -32001, &message),
            },
            Err(error) => error_response(id, -32001, &error.to_string()),
        }
    }
}
