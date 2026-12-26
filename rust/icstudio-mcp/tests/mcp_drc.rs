//! DRC MCP surface: `drc.run`, persisted reports, bounded `icstudio://drc`
//! resources, and the documented error codes.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, escape, parse};
use icstudio_project::{
    Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, LibraryTechnologies, LinkKind,
    ProjectStore, Rect, TechnologyStore, ViewLink, ViewLinks, parse_lef,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

const DECK: &str = "ICSTUDIO_DRC\t1\n\
layer\tM1\t1\t0\nlayer\tM2\t2\t0\nlayer\tM3\t3\t0\n\
rule\tM1.WIDTH\tmin_width\tM1\t10\n\
rule\tM1.SPACE\tmin_spacing\tM1\tM1\t20\n\
rule\tM2.ENCLOSE\tenclosure\tM2\tM3\t10\n";

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-drc-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn serve(server: &McpServer, requests: &[String]) -> Vec<JsonValue> {
    let input = format!("{}\n", requests.join("\n"));
    let mut output = Vec::new();
    server
        .serve(&mut Cursor::new(input.into_bytes()), &mut output)
        .unwrap();
    String::from_utf8(output)
        .unwrap()
        .lines()
        .map(|line| parse(line).expect("response is JSON"))
        .collect()
}

fn tool_call(id: u64, name: &str, arguments: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}"
    )
}

fn resource_read(id: u64, uri: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"resources/read\",\"params\":{{\"uri\":\"{uri}\"}}}}"
    )
}

fn resources_list(id: u64) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"resources/list\",\"params\":{{}}}}")
}

fn structured(response: &JsonValue) -> &JsonValue {
    response
        .get("result")
        .unwrap_or_else(|| panic!("successful result: {response:?}"))
        .get("structuredContent")
        .expect("structured content")
}

fn error_code(response: &JsonValue) -> i64 {
    response
        .get("error")
        .expect("error response")
        .get("code")
        .expect("error code")
        .as_i64()
        .expect("integer code")
}

fn error_message(response: &JsonValue) -> &str {
    response
        .get("error")
        .expect("error response")
        .get("message")
        .expect("error message")
        .as_str()
        .expect("string message")
}

fn resource_text(response: &JsonValue) -> String {
    response
        .get("result")
        .expect("successful resource read")
        .get("contents")
        .expect("contents")
        .as_array()
        .expect("contents array")[0]
        .get("text")
        .and_then(JsonValue::as_str)
        .expect("text body")
        .to_string()
}

fn rect_shape(
    layer: u16,
    datatype: u16,
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
) -> LayoutShape {
    LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn layout(name: &str, shapes: Vec<LayoutShape>) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
    };
    let mut cells = BTreeMap::new();
    cells.insert("TOP".to_string(), cell);
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    }
}

/// One seeded violation of each kind: a 5 DBU-wide shape, a 5 DBU gap, and an
/// M3 shape only 5 DBU inside M2.
fn seeded_layout() -> Layout {
    layout(
        "drc_demo",
        vec![
            rect_shape(1, 0, 0, 0, 5, 100),
            rect_shape(1, 0, 100, 0, 110, 100),
            rect_shape(1, 0, 115, 0, 125, 100),
            rect_shape(2, 0, 0, 200, 100, 300),
            rect_shape(3, 0, 5, 210, 90, 290),
        ],
    )
}

fn project_with(layout: &Layout) -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "drc-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    LayoutStore::save(&root, layout).unwrap();
    root
}

/// LEF fixture for `rulesFromAttached:true`, mirroring the CLI
/// `--rules-from-attached` fixture: `metal1` ROUTING with WIDTH/SPACING,
/// CUT `via1` (counted in the numbering; emits WIDTH/SPACING rules),
/// and `metal2` ROUTING with WIDTH only. Included-order numbering
/// therefore gives `metal1` `(1, 0)` and `metal2` `(3, 2)`, and the
/// generated partial base deck has exactly five rules (`metal1.WIDTH`
/// 200, `metal1.SPACE` 100, `via1.WIDTH` 200, `via1.SPACE` 200,
/// `metal2.WIDTH` 100 at 1000 DBU/micron).
const ATTACHED_LEF: &str = r#"VERSION 5.8 ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
  SPACING 0.10 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END via1
LAYER metal2
  TYPE ROUTING ;
  WIDTH 0.10 ;
END metal2
END LIBRARY
"#;

/// Layout for the generated-deck tests at 1e-9 m/DBU (1000 DBU/micron):
/// on `(1, 0)` two 200x200 rects with a 50-DBU gap below the 100-DBU
/// `metal1.SPACE` rule and both extents at least the 200-DBU width rule
/// (the engine's `min_width` is the smaller extent, so the width rule
/// is clean); on `(3, 2)` one 50-DBU-wide rect below the 100-DBU
/// `metal2.WIDTH` rule. Hence `checkedRules` 5, `checkedShapes` 3 and
/// exactly two violations: `metal1.SPACE` and `metal2.WIDTH`.
fn attached_layout() -> Layout {
    layout(
        "drc_attached_demo",
        vec![
            rect_shape(1, 0, 0, 0, 200, 200),
            rect_shape(1, 0, 250, 0, 450, 200),
            rect_shape(3, 2, 0, 250, 50, 350),
        ],
    )
}

fn store_attached_technology(root: &Path, name: &str, lef_text: &str) {
    let library = parse_lef(lef_text).expect("parse LEF fixture");
    TechnologyStore::save_new(root, name, &library).expect("store technology fixture");
}

fn write_attached_workspace(root: &Path, name: &str) {
    let workspace_path = root.join(".icstudio").join("workspace.json");
    std::fs::create_dir_all(workspace_path.parent().unwrap()).unwrap();
    std::fs::write(
        &workspace_path,
        format!("{{\"attachedTechnology\":\"{name}\"}}"),
    )
    .unwrap();
}

/// A project holding [`attached_layout`] with `ATTACHED_LEF` stored as
/// technology `tech1` and recorded as the workspace-attached technology.
fn project_with_attached() -> PathBuf {
    let root = project_with(&attached_layout());
    store_attached_technology(&root, "tech1", ATTACHED_LEF);
    write_attached_workspace(&root, "tech1");
    root
}

fn drc_arguments(layout: &str, deck: &str, persist: Option<bool>) -> String {
    let persist = persist
        .map(|value| format!(",\"persist\":{value}"))
        .unwrap_or_default();
    format!(
        "{{\"layout\":\"{}\",\"rules\":\"{}\"{persist}}}",
        escape(layout),
        escape(deck)
    )
}

fn persisted_run(summary: &JsonValue) -> String {
    summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id")
        .to_string()
}

#[test]
fn drc_run_summarizes_seeded_violations() {
    let root = project_with(&seeded_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "drc.run",
            &drc_arguments("drc_demo", DECK, None),
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("layout").unwrap().as_str(), Some("drc_demo"));
    assert_eq!(summary.get("checkedRules").unwrap().as_i64(), Some(3));
    assert_eq!(summary.get("checkedShapes").unwrap().as_i64(), Some(5));
    assert_eq!(summary.get("violationCount").unwrap().as_i64(), Some(3));
    let by_rule = summary.get("byRule").unwrap();
    assert_eq!(by_rule.get("M1.WIDTH").unwrap().as_i64(), Some(1));
    assert_eq!(by_rule.get("M1.SPACE").unwrap().as_i64(), Some(1));
    assert_eq!(by_rule.get("M2.ENCLOSE").unwrap().as_i64(), Some(1));
    assert_eq!(
        summary.get("violations").unwrap().as_array().unwrap().len(),
        3
    );
    assert!(summary.get("persistedRun").is_none());
    assert!(!root.join(".icstudio/drc").exists());
}

#[test]
fn drc_persist_round_trips_through_the_bounded_resource() {
    let root = project_with(&seeded_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = drc_arguments("drc_demo", DECK, Some(true));
    let responses = serve(&server, &[tool_call(2, "drc.run", &arguments)]);
    let run = persisted_run(structured(&responses[0]));
    assert!(run.starts_with("drc_demo-drc-"), "{run}");
    assert_eq!(run.len(), "drc_demo-drc-".len() + 8, "{run}");

    // The full report is on disk; the resource read is bounded.
    let report_path = root.join(".icstudio/drc").join(&run).join("report.json");
    let full = parse(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(full.get("violations").unwrap().as_array().unwrap().len(), 3);

    let drc_uri = format!("icstudio://drc/{run}");
    let responses = serve(
        &server,
        &[
            resources_list(3),
            resource_read(4, "icstudio://drc"),
            resource_read(5, &drc_uri),
        ],
    );
    let uris: Vec<&str> = responses[0]
        .get("result")
        .unwrap()
        .get("resources")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|resource| resource.get("uri"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert!(uris.contains(&"icstudio://drc"));
    assert!(uris.contains(&drc_uri.as_str()));

    let index = parse(&resource_text(&responses[1])).unwrap();
    assert_eq!(
        index.get("runIds").unwrap().as_array().unwrap()[0].as_str(),
        Some(run.as_str())
    );

    let body = parse(&resource_text(&responses[2])).unwrap();
    assert_eq!(body.get("layout").unwrap().as_str(), Some("drc_demo"));
    assert_eq!(body.get("checkedRules").unwrap().as_i64(), Some(3));
    assert_eq!(body.get("checkedShapes").unwrap().as_i64(), Some(5));
    assert_eq!(body.get("violationCount").unwrap().as_i64(), Some(3));
    assert_eq!(body.get("violations").unwrap().as_array().unwrap().len(), 3);

    // The run id is deterministic for the same layout bytes and deck.
    let responses = serve(&server, &[tool_call(6, "drc.run", &arguments)]);
    assert_eq!(persisted_run(structured(&responses[0])), run);
}

#[test]
fn bounded_drc_reads_cap_violations_at_32() {
    let shapes = (0..40)
        .map(|index| rect_shape(1, 0, index * 100, 0, index * 100 + 5, 100))
        .collect();
    let root = project_with(&layout("many", shapes));
    let deck = "ICSTUDIO_DRC\t1\nlayer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t10\n";
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            7,
            "drc.run",
            &drc_arguments("many", deck, Some(true)),
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("violationCount").unwrap().as_i64(), Some(40));
    assert_eq!(
        summary.get("violations").unwrap().as_array().unwrap().len(),
        32
    );
    assert_eq!(
        summary.get("byRule").unwrap().get("W").unwrap().as_i64(),
        Some(40)
    );

    let run = persisted_run(summary);
    let responses = serve(
        &server,
        &[resource_read(8, &format!("icstudio://drc/{run}"))],
    );
    let body = parse(&resource_text(&responses[0])).unwrap();
    assert_eq!(body.get("violationCount").unwrap().as_i64(), Some(40));
    assert_eq!(
        body.get("violations").unwrap().as_array().unwrap().len(),
        32
    );
}

#[test]
fn unknown_drc_run_is_an_unknown_resource() {
    let root = project_with(&seeded_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            resource_read(9, "icstudio://drc/nope-drc-00000000"),
            // A run id is one path component: traversal is unknown, not opened.
            resource_read(10, "icstudio://drc/../../escape"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32002);
    assert_eq!(error_code(&responses[1]), -32002);

    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            resource_read(11, "icstudio://drc"),
            resource_read(12, "icstudio://drc/any-drc-00000000"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32003);
}

#[test]
fn drc_errors_map_to_the_documented_codes() {
    // No active project.
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(
            13,
            "drc.run",
            &drc_arguments("drc_demo", DECK, None),
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);

    let root = project_with(&seeded_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            // Missing required parameters.
            tool_call(14, "drc.run", "{\"layout\":\"drc_demo\"}"),
            tool_call(15, "drc.run", "{\"rules\":\"ICSTUDIO_DRC\\t1\"}"),
            // Unknown stored layout.
            tool_call(16, "drc.run", &drc_arguments("missing", DECK, None)),
            // Bad deck: missing header, then an unknown layer reference.
            tool_call(
                17,
                "drc.run",
                &drc_arguments("drc_demo", "layer\tM1\t1\t0", None),
            ),
            tool_call(
                18,
                "drc.run",
                &drc_arguments(
                    "drc_demo",
                    "ICSTUDIO_DRC\t1\nrule\tR\tmin_width\tM9\t10\n",
                    None,
                ),
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert_eq!(error_code(&responses[1]), -32602);
    assert_eq!(error_code(&responses[2]), -32001);
    assert_eq!(error_code(&responses[3]), -32001);
    assert!(error_message(&responses[3]).contains("line 1"));
    assert_eq!(error_code(&responses[4]), -32001);
    assert!(error_message(&responses[4]).contains("line 2"));
    assert!(error_message(&responses[4]).contains("unknown layer 'M9'"));
}

#[test]
fn drc_run_rules_from_attached_generates_partial_base_deck() {
    // Counts derived in the `attached_layout` fixture comment: the
    // generated deck has five rules over three shapes, with exactly
    // the `metal1.SPACE` (50 < 100 gap) and `metal2.WIDTH` (50 < 100
    // smaller extent) violations; `metal1.WIDTH` is clean because both
    // rects have both extents at the 200-DBU minimum.
    let root = project_with_attached();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            20,
            "drc.run",
            "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("layout").unwrap().as_str(),
        Some("drc_attached_demo")
    );
    assert_eq!(summary.get("checkedRules").unwrap().as_i64(), Some(5));
    assert_eq!(summary.get("checkedShapes").unwrap().as_i64(), Some(3));
    assert_eq!(summary.get("violationCount").unwrap().as_i64(), Some(2));
    let by_rule = summary.get("byRule").unwrap();
    assert_eq!(by_rule.get("metal1.SPACE").unwrap().as_i64(), Some(1));
    assert_eq!(by_rule.get("metal2.WIDTH").unwrap().as_i64(), Some(1));
    assert!(by_rule.get("metal1.WIDTH").is_none(), "{summary:?}");
    let violations = summary.get("violations").unwrap().as_array().unwrap();
    let rule_kinds: Vec<(&str, &str)> = violations
        .iter()
        .map(|violation| {
            (
                violation.get("rule").unwrap().as_str().unwrap(),
                violation.get("kind").unwrap().as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        rule_kinds,
        vec![
            ("metal1.SPACE", "min_spacing"),
            ("metal2.WIDTH", "min_width"),
        ],
        "{summary:?}"
    );
    assert!(summary.get("persistedRun").is_none());
    assert!(!root.join(".icstudio/drc").exists());
}

#[test]
fn drc_run_rules_from_attached_rejects_both_and_neither_sources() {
    let root = project_with_attached();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let both = format!(
        "{{\"layout\":\"drc_attached_demo\",\"rules\":\"{}\",\"rulesFromAttached\":true,\"persist\":true}}",
        escape(DECK)
    );
    let responses = serve(
        &server,
        &[
            // Both sources: `-32602` naming both fields.
            tool_call(21, "drc.run", &both),
            // Neither source: the legacy missing-`rules` wording,
            // byte-identical to what `required_string` reported for a
            // missing `rules` field before this argument existed.
            tool_call(22, "drc.run", "{\"layout\":\"drc_attached_demo\"}"),
            // `rulesFromAttached:false` counts as absent, so this is
            // the same neither case with the same legacy wording.
            tool_call(
                23,
                "drc.run",
                "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":false}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    let both_message = error_message(&responses[0]);
    assert!(both_message.contains("'rules'"), "{both_message}");
    assert!(
        both_message.contains("'rulesFromAttached'"),
        "{both_message}"
    );
    assert_eq!(error_code(&responses[1]), -32602);
    assert_eq!(
        error_message(&responses[1]),
        "missing JSON string field 'rules'"
    );
    assert_eq!(error_code(&responses[2]), -32602);
    assert_eq!(
        error_message(&responses[2]),
        "missing JSON string field 'rules'"
    );
    assert!(!root.join(".icstudio/drc").exists());
}

#[test]
fn drc_run_rules_from_attached_requires_an_attached_technology() {
    // No workspace session at all: nothing is attached.
    let root = project_with(&attached_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            24,
            "drc.run",
            "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true,\"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(
        message.contains("'rulesFromAttached' requires an attached technology"),
        "{message}"
    );
    assert!(!root.join(".icstudio/drc").exists());
}

#[test]
fn drc_run_rules_from_attached_deleted_attachment_is_unknown_technology() {
    let root = project_with_attached();
    // Attached, then the stored technology is deleted: the store's
    // verbatim `unknown technology 'tech1'` surfaces as `-32001`.
    let stored = TechnologyStore::path(&root, "tech1").expect("stored technology path");
    std::fs::remove_file(&stored).expect("delete stored technology");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            25,
            "drc.run",
            "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true,\"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert_eq!(error_message(&responses[0]), "unknown technology 'tech1'");
    assert!(!root.join(".icstudio/drc").exists());
}

#[test]
fn drc_run_rules_from_attached_names_dbu_and_generator_failures() {
    // 3e-9 m/DBU is not an exact integer number of DBU per micron: the
    // layout-Dbu derivation fails by name before any deck is generated.
    let mut bad_dbu_layout = attached_layout();
    bad_dbu_layout.dbu_in_meters = 3e-9;
    let root = project_with(&bad_dbu_layout);
    store_attached_technology(&root, "tech1", ATTACHED_LEF);
    write_attached_workspace(&root, "tech1");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            26,
            "drc.run",
            "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true,\"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("dbu_per_micron"), "{message}");
    assert!(message.contains("exact positive integer"), "{message}");
    assert!(!root.join(".icstudio/drc").exists());

    // A valid layout against an attached LEF whose ROUTING layers carry
    // no WIDTH/SPACING: the generator's zero-rules error, verbatim.
    let root = project_with(&attached_layout());
    store_attached_technology(
        &root,
        "norules",
        "LAYER metal1\n  TYPE ROUTING ;\n  PITCH 0.50 ;\nEND metal1\n",
    );
    write_attached_workspace(&root, "norules");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            27,
            "drc.run",
            "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true,\"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(
        message.contains("generated DRC deck would contain no rules"),
        "{message}"
    );
    assert!(!root.join(".icstudio/drc").exists());
}

#[test]
fn drc_run_explicit_rules_ignore_the_attachment() {
    // An explicit `rules` deck is used verbatim even with a technology
    // attached (here even deleted, so the attachment is never
    // consulted), and `rulesFromAttached:false` beside it counts as
    // absent rather than a second source: the seeded-layout summary is
    // the unchanged one from `drc_run_summarizes_seeded_violations`.
    let root = project_with(&seeded_layout());
    store_attached_technology(&root, "tech1", ATTACHED_LEF);
    write_attached_workspace(&root, "tech1");
    let deleted = TechnologyStore::path(&root, "tech1").expect("stored technology path");
    std::fs::remove_file(&deleted).expect("delete stored technology");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = format!(
        "{{\"layout\":\"drc_demo\",\"rules\":\"{}\",\"rulesFromAttached\":false}}",
        escape(DECK)
    );
    let responses = serve(&server, &[tool_call(28, "drc.run", &arguments)]);
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("layout").unwrap().as_str(), Some("drc_demo"));
    assert_eq!(summary.get("checkedRules").unwrap().as_i64(), Some(3));
    assert_eq!(summary.get("checkedShapes").unwrap().as_i64(), Some(5));
    assert_eq!(summary.get("violationCount").unwrap().as_i64(), Some(3));
    let by_rule = summary.get("byRule").unwrap();
    assert_eq!(by_rule.get("M1.WIDTH").unwrap().as_i64(), Some(1));
    assert_eq!(by_rule.get("M1.SPACE").unwrap().as_i64(), Some(1));
    assert_eq!(by_rule.get("M2.ENCLOSE").unwrap().as_i64(), Some(1));
    assert!(!root.join(".icstudio/drc").exists());
}

// --- Per-layout technology sidecar precedence for `rulesFromAttached` ---

/// `ATTACHED_LEF` with a 40-DBU `metal1.SPACE` rule (spacing
/// 0.04 um) instead of 100 DBU: against [`attached_layout`] the
/// 50-DBU gap is then clean, leaving only the `metal2.WIDTH`
/// violation, so the violation count names the supplying rung.
const SIDECAR_LEF: &str = r#"VERSION 5.8 ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
  SPACING 0.04 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END via1
LAYER metal2
  TYPE ROUTING ;
  WIDTH 0.10 ;
END metal2
END LIBRARY
"#;

#[test]
fn drc_run_per_layout_sidecar_beats_workspace_attachment() {
    // Workspace tech1 (ATTACHED_LEF) would give 2 violations; the
    // sidecar tech (spacing 40) gives exactly 1. With both recorded,
    // the sidecar rung wins.
    let root = project_with_attached();
    store_attached_technology(&root, "sidetech", SIDECAR_LEF);
    LayoutStore::set_technology(&root, "drc_attached_demo", Some("sidetech")).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            40,
            "drc.run",
            "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("checkedRules").unwrap().as_i64(), Some(5));
    assert_eq!(
        summary.get("violationCount").unwrap().as_i64(),
        Some(1),
        "sidecar spacing 40 clears metal1.SPACE: {summary:?}"
    );
    assert_eq!(
        summary
            .get("byRule")
            .unwrap()
            .get("metal2.WIDTH")
            .unwrap()
            .as_i64(),
        Some(1)
    );

    // Sidecar only (no workspace session at all): same deck.
    let root = project_with(&attached_layout());
    store_attached_technology(&root, "sidetech", SIDECAR_LEF);
    LayoutStore::set_technology(&root, "drc_attached_demo", Some("sidetech")).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            41,
            "drc.run",
            "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("violationCount").unwrap().as_i64(), Some(1));
}

#[test]
fn drc_run_corrupt_or_deleted_sidecar_never_falls_back() {
    // Corrupt sidecar with a valid workspace attachment: the named
    // -32001 surfaces verbatim and nothing is run or persisted.
    let root = project_with_attached();
    let tech_path = LayoutStore::technology_path(&root, "drc_attached_demo").expect("sidecar path");
    std::fs::write(&tech_path, "bad tech name!").unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            42,
            "drc.run",
            "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true,\"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    let message = error_message(&responses[0]);
    assert!(
        message.contains("is not a valid technology name"),
        "corrupt sidecar wording verbatim: {message}"
    );
    assert!(!root.join(".icstudio/drc").exists());

    // Sidecar naming a deleted technology: the store's unknown
    // technology for the SIDECAR name, again with no fallback to the
    // (valid) workspace attachment.
    let root = project_with_attached();
    LayoutStore::set_technology(&root, "drc_attached_demo", Some("ghosttech")).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            43,
            "drc.run",
            "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true,\"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(
        error_message(&responses[0]),
        "unknown technology 'ghosttech'"
    );
    assert!(!root.join(".icstudio/drc").exists());
}

// --- Per-library rung of the effective technology for
// `rulesFromAttached` ---

/// A project holding [`attached_layout`] linked (layout view
/// `analog/inv/layout` -> `drc_attached_demo`), with the workspace
/// attachment `tech1` ([`ATTACHED_LEF`], spacing 100) and the
/// library assignment `analog -> libtech` ([`SIDECAR_LEF`],
/// spacing 40). The two technologies generate different decks
/// against the fixture layout (2 vs 1 violations), so the counts
/// name the supplying rung.
fn project_with_library_rung() -> PathBuf {
    let root = unique_temp();
    let mut store = ProjectStore::create(
        &root,
        "drc-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    let project = store
        .project()
        .clone()
        .with_library_added("analog")
        .unwrap()
        .with_cell_added("analog", "inv")
        .unwrap()
        .with_view_added("analog", "inv", "layout", "layout")
        .unwrap();
    store.save(project).unwrap();
    drop(store);
    LayoutStore::save(&root, &attached_layout()).unwrap();
    store_attached_technology(&root, "tech1", ATTACHED_LEF);
    store_attached_technology(&root, "libtech", SIDECAR_LEF);
    write_attached_workspace(&root, "tech1");
    let snapshot = ProjectStore::open(&root).unwrap().snapshot();
    let mut links = ViewLinks::new();
    links
        .link(
            &snapshot,
            "analog",
            "inv",
            "layout",
            ViewLink::new(LinkKind::Layout, "drc_attached_demo").unwrap(),
        )
        .unwrap();
    links.save_to(&root).unwrap();
    set_library_assignment(&root, Some("libtech"));
    root
}

/// Sets (`Some`) or clears (`None`) the `analog` library-technology
/// assignment of `root`.
fn set_library_assignment(root: &Path, technology: Option<&str>) {
    let mut registry = LibraryTechnologies::load(root).unwrap();
    match technology {
        Some(name) => {
            registry.set("analog", name).unwrap();
        }
        None => {
            registry.clear("analog").unwrap();
        }
    }
    registry.save_to(root).unwrap();
}

#[test]
fn drc_run_rules_from_attached_uses_library_rung() {
    let root = project_with_library_rung();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let run = |id: u64| {
        let responses = serve(
            &server,
            &[tool_call(
                id,
                "drc.run",
                "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true}",
            )],
        );
        structured(&responses[0]).clone()
    };

    // Library rung (libtech, spacing 40) beats the workspace
    // attachment (tech1, spacing 100): the 50-DBU gap is clean, so
    // exactly the `metal2.WIDTH` violation remains.
    let summary = run(50);
    assert_eq!(summary.get("checkedRules").unwrap().as_i64(), Some(5));
    assert_eq!(
        summary.get("violationCount").unwrap().as_i64(),
        Some(1),
        "library spacing 40 clears metal1.SPACE: {summary:?}"
    );
    let by_rule = summary.get("byRule").unwrap();
    assert_eq!(by_rule.get("metal2.WIDTH").unwrap().as_i64(), Some(1));
    assert!(by_rule.get("metal1.SPACE").is_none(), "{summary:?}");

    // Counts differ by technology: with the library assignment
    // cleared, the workspace deck (spacing 100) gives both
    // violations again.
    set_library_assignment(&root, None);
    let summary = run(51);
    assert_eq!(
        summary.get("violationCount").unwrap().as_i64(),
        Some(2),
        "workspace spacing 100 violates metal1.SPACE: {summary:?}"
    );
    let by_rule = summary.get("byRule").unwrap();
    assert_eq!(by_rule.get("metal1.SPACE").unwrap().as_i64(), Some(1));
    assert_eq!(by_rule.get("metal2.WIDTH").unwrap().as_i64(), Some(1));

    // Library rung alone (no workspace session at all): same
    // 1-violation deck as the first run.
    set_library_assignment(&root, Some("libtech"));
    std::fs::remove_file(root.join(".icstudio").join("workspace.json")).unwrap();
    let summary = run(52);
    assert_eq!(
        summary.get("violationCount").unwrap().as_i64(),
        Some(1),
        "library-only deck: {summary:?}"
    );
}

/// Sets the per-cell registry assignment `analog/inv` of `root` to
/// `technology` (`Some`) or clears it (`None`).
fn set_cell_assignment(root: &Path, technology: Option<&str>) {
    let mut registry = LibraryTechnologies::load(root).unwrap();
    match technology {
        Some(name) => {
            registry.set_cell("analog", "inv", name).unwrap();
        }
        None => {
            registry.clear_cell("analog", "inv").unwrap();
        }
    }
    registry.save_to(root).unwrap();
}

#[test]
fn drc_run_rules_from_attached_cell_rung_beats_library_and_sidecar_beats_cell() {
    // The library-rung fixture: workspace `tech1` (spacing 100) and
    // library `analog -> libtech` (spacing 40). The workspace deck
    // alone loses to the library deck (see the library-rung test),
    // so a flip back to the 2-violation spacing-100 deck can only
    // come from the cell rung supplying `tech1`.
    let root = project_with_library_rung();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let run = |id: u64| {
        let responses = serve(
            &server,
            &[tool_call(
                id,
                "drc.run",
                "{\"layout\":\"drc_attached_demo\",\"rulesFromAttached\":true}",
            )],
        );
        structured(&responses[0]).clone()
    };

    set_cell_assignment(&root, Some("tech1"));
    let summary = run(60);
    assert_eq!(
        summary.get("violationCount").unwrap().as_i64(),
        Some(2),
        "cell spacing 100 beats library spacing 40: {summary:?}"
    );
    let by_rule = summary.get("byRule").unwrap();
    assert_eq!(by_rule.get("metal1.SPACE").unwrap().as_i64(), Some(1));
    assert_eq!(by_rule.get("metal2.WIDTH").unwrap().as_i64(), Some(1));

    // Sidecar (libtech, spacing 40) beats the cell rung (tech1).
    LayoutStore::set_technology(&root, "drc_attached_demo", Some("libtech")).unwrap();
    let summary = run(61);
    assert_eq!(
        summary.get("violationCount").unwrap().as_i64(),
        Some(1),
        "sidecar spacing 40 beats cell spacing 100: {summary:?}"
    );

    // Clearing the cell assignment (and the sidecar) restores the
    // library deck.
    LayoutStore::set_technology(&root, "drc_attached_demo", None).unwrap();
    set_cell_assignment(&root, None);
    let summary = run(62);
    assert_eq!(
        summary.get("violationCount").unwrap().as_i64(),
        Some(1),
        "library deck again after clearing cell and sidecar: {summary:?}"
    );
}
