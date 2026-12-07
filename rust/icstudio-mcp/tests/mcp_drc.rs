//! DRC MCP surface: `drc.run`, persisted reports, bounded `icstudio://drc`
//! resources, and the documented error codes.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, escape, parse};
use icstudio_project::{
    Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, ProjectStore, Rect,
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
