//! EM MCP surface: `em.extract` in both modes, the 16-conductor cap, and the
//! documented error codes.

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
        "icstudio-mcp-em-{}-{}",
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
        "em-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    LayoutStore::save(&root, layout).unwrap();
    root
}

fn arguments(layout: &str, mode: &str, refinement: Option<usize>) -> String {
    let refinement = refinement
        .map(|value| format!(",\"refinement\":{value}"))
        .unwrap_or_default();
    format!("{{\"layout\":\"{layout}\",\"mode\":\"{mode}\"{refinement}}}")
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

#[test]
fn electrostatic_mode_returns_a_bounded_matrix() {
    let root = project_with(&two_wire_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "em.extract",
            &arguments("two_wires", "electrostatic", Some(4)),
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("mode").and_then(JsonValue::as_str),
        Some("electrostatic")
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
    assert!(summary.get("minEigenvalue").unwrap().as_f64().unwrap() > 0.0);
    assert_eq!(summary.get("passive"), Some(&JsonValue::Bool(true)));
    assert!(summary.get("iterations").unwrap().as_i64().unwrap() > 0);
    assert!(summary.get("residual").unwrap().as_f64().unwrap() <= 1e-10);
}

#[test]
fn mom_mode_returns_a_bounded_matrix() {
    let root = project_with(&two_wire_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "em.extract",
            &arguments("two_wires", "mom", Some(2)),
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("mode").and_then(JsonValue::as_str), Some("mom"));
    let values = matrix(summary);
    assert_eq!(values.len(), 2);
    assert!(values[0][0] > 0.0);
    assert!(values[0][1] < 0.0);
    assert_eq!(values[0][1], values[1][0]);
    assert!(summary.get("minEigenvalue").unwrap().as_f64().unwrap() > 0.0);
    assert_eq!(summary.get("passive"), Some(&JsonValue::Bool(true)));
    // The MoM path is a dense solve: no iterative counters.
    assert!(summary.get("iterations").is_none());
}

#[test]
fn the_conductor_cap_is_sixteen() {
    // Twenty isolated wires on one layer.
    let shapes = (0..20)
        .map(|index| shape(1, index * 10, 0, index * 10 + 4, 4))
        .collect();
    let root = project_with(&layout("many", shapes));
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "em.extract",
            &arguments("many", "electrostatic", Some(2)),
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
}

#[test]
fn bad_modes_and_refinements_are_invalid_params() {
    let root = project_with(&two_wire_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(4, "em.extract", &arguments("two_wires", "bogus", None)),
            tool_call(
                5,
                "em.extract",
                &arguments("two_wires", "electrostatic", Some(0)),
            ),
            tool_call(
                6,
                "em.extract",
                &arguments("two_wires", "electrostatic", Some(9)),
            ),
            tool_call(7, "em.extract", &arguments("two_wires", "mom", Some(5))),
            tool_call(8, "em.extract", "{\"mode\":\"mom\"}"),
            tool_call(9, "em.extract", "{\"layout\":\"two_wires\"}"),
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
        &[tool_call(
            10,
            "em.extract",
            &arguments("missing", "mom", None),
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);

    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(
            11,
            "em.extract",
            &arguments("two_wires", "mom", None),
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}
