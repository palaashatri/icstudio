//! Field-PEX MCP surface: `pex.field` bounded summary, the 16-conductor and
//! 8-eigenvalue caps, persistence, and the documented error codes.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{
    Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, ProjectStore, Rect,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-fieldpex-{}-{}",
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

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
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
        dbu_in_meters: 1e-6,
        top: "TOP".to_string(),
        cells,
    }
}

fn project_with(layout: &Layout) -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "fieldpex-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    LayoutStore::save(&root, layout).unwrap();
    root
}

/// Two disjoint wires on one layer.
fn two_wire_layout() -> Layout {
    layout(
        "two_wires",
        vec![shape(1, 0, 0, 10, 4), shape(1, 14, 0, 24, 4)],
    )
}

fn matrix(summary: &JsonValue) -> Vec<Vec<f64>> {
    summary
        .get("capacitanceMatrix")
        .expect("matrix")
        .as_array()
        .expect("matrix rows")
        .iter()
        .map(|row| {
            row.as_array()
                .expect("matrix row")
                .iter()
                .map(|value| value.as_f64().expect("matrix entry"))
                .collect()
        })
        .collect()
}

fn number_list(summary: &JsonValue, key: &str) -> Vec<f64> {
    summary
        .get(key)
        .unwrap_or_else(|| panic!("{key}"))
        .as_array()
        .unwrap_or_else(|| panic!("{key} array"))
        .iter()
        .map(|value| value.as_f64().expect("number"))
        .collect()
}

#[test]
fn field_extraction_returns_a_bounded_matrix() {
    let root = project_with(&two_wire_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(1, "pex.field", "{\"layout\":\"two_wires\"}")],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("layout").and_then(JsonValue::as_str),
        Some("two_wires")
    );
    assert_eq!(summary.get("truncated"), Some(&JsonValue::Bool(false)));
    let conductors = summary.get("conductors").unwrap().as_array().unwrap();
    assert_eq!(conductors.len(), 2);
    assert_eq!(conductors[0].as_str(), Some("L1D0#0"));
    assert_eq!(conductors[1].as_str(), Some("L1D0#1"));
    let values = matrix(summary);
    assert_eq!(values.len(), 2);
    assert_eq!(values[0].len(), 2);
    assert!(values[0][0] > 0.0);
    assert!(values[1][1] > 0.0);
    // Maxwell convention: coupling is negative and reciprocal.
    assert!(values[0][1] < 0.0);
    assert_eq!(values[0][1], values[1][0]);
    assert!(number_list(summary, "dominantEigenvalues")[0] > 0.0);
    assert_eq!(summary.get("passive"), Some(&JsonValue::Bool(true)));
    assert!(summary.get("iterations").unwrap().as_i64().unwrap() > 0);
    assert!(summary.get("residual").unwrap().as_f64().unwrap() <= 1e-10);
}

#[test]
fn the_conductor_and_eigenvalue_caps_are_sixteen_and_eight() {
    // Twenty isolated wires on one layer.
    let shapes = (0..20)
        .map(|index| shape(1, index * 10, 0, index * 10 + 4, 4))
        .collect();
    let root = project_with(&layout("many", shapes));
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "pex.field",
            "{\"layout\":\"many\",\"refinement\":1}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("truncated"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        summary.get("conductors").unwrap().as_array().unwrap().len(),
        16
    );
    let values = matrix(summary);
    assert_eq!(values.len(), 16);
    assert!(values.iter().all(|row| row.len() == 16));
    assert_eq!(number_list(summary, "dominantEigenvalues").len(), 8);
}

#[test]
fn bad_refinements_and_orders_are_invalid_params() {
    let root = project_with(&two_wire_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(
                3,
                "pex.field",
                "{\"layout\":\"two_wires\",\"refinement\":0}",
            ),
            tool_call(
                4,
                "pex.field",
                "{\"layout\":\"two_wires\",\"refinement\":5}",
            ),
            tool_call(5, "pex.field", "{\"layout\":\"two_wires\",\"maxOrder\":0}"),
            tool_call(6, "pex.field", "{\"layout\":\"two_wires\",\"maxOrder\":17}"),
            tool_call(7, "pex.field", "{}"),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32602);
    }
}

#[test]
fn unknown_layouts_and_missing_projects_map_to_the_documented_codes() {
    let root = project_with(&two_wire_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(8, "pex.field", "{\"layout\":\"missing\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001);

    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(9, "pex.field", "{\"layout\":\"two_wires\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

#[test]
fn persist_writes_the_full_json_deterministically() {
    let root = project_with(&two_wire_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            10,
            "pex.field",
            "{\"layout\":\"two_wires\",\"persist\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    let run = summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id")
        .to_string();
    assert!(run.starts_with("two_wires-fieldpex-"), "{run}");
    let path = root
        .join(".icstudio/fieldpex")
        .join(&run)
        .join("result.json");
    let full = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        full.get("conductors").unwrap().as_array().unwrap().len(),
        matrix(summary).len()
    );
    assert_eq!(
        full.get("capacitanceMatrix")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        matrix(summary).len()
    );
    assert!(full.get("meshNodes").unwrap().as_i64().unwrap() > 0);
    assert!(full.get("meshCells").unwrap().as_i64().unwrap() > 0);
    // The same inputs produce the same run id.
    let responses = serve(
        &server,
        &[tool_call(
            11,
            "pex.field",
            "{\"layout\":\"two_wires\",\"persist\":true}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("persistedRun")
            .and_then(JsonValue::as_str),
        Some(run.as_str())
    );
}
