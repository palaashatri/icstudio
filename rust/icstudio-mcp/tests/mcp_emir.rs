//! EM/IR MCP surface: `emir.solve` bounded summary, the 32/64 caps,
//! persisted results, and the documented error codes.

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
        "icstudio-mcp-emir-{}-{}",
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

fn number(summary: &JsonValue, key: &str) -> f64 {
    summary
        .get(key)
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("numeric field '{key}': {summary:?}"))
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
        "emir-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    LayoutStore::save(&root, layout).unwrap();
    root
}

/// One 10 um x 1 um bar: 10 squares at 0.1 ohm per square is 1 ohm.
fn bar_layout() -> Layout {
    layout("bar", vec![shape(1, 0, 0, 10, 1)])
}

#[test]
fn solve_returns_a_bounded_summary() {
    let root = project_with(&bar_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(1, "emir.solve", "{\"layout\":\"bar\"}")],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("net").and_then(JsonValue::as_str), Some("N$0"));
    // 1 mA through 1 ohm.
    assert!(
        (number(summary, "maxIrDrop") / 1e-3 - 1.0).abs() < 1e-5,
        "{summary:?}"
    );
    // J = 1 mA / (1 um * 0.5 um) = 2e9 A/m2 against the 1e10 default limit.
    assert!(
        (number(summary, "worstEmRatio") - 0.2).abs() < 1e-5,
        "{summary:?}"
    );
    assert_eq!(
        summary.get("violatedBranches").unwrap().as_array().unwrap(),
        &Vec::<JsonValue>::new()
    );
    let nodes = summary.get("nodes").unwrap().as_array().unwrap();
    assert_eq!(nodes.len(), 2);
    // I^2 R.
    assert!(
        (number(summary, "powerDissipated") / 1e-6 - 1.0).abs() < 1e-5,
        "{summary:?}"
    );
    assert_eq!(summary.get("converged"), Some(&JsonValue::Bool(true)));
    assert!(number(summary, "residual") <= 1e-10);
    assert!(summary.get("persistedRun").is_none());
    assert!(!root.join(".icstudio/emir").exists());
}

#[test]
fn the_node_and_violation_caps_are_enforced() {
    // A hundred touching segments: 101 nodes and 100 branches, every branch
    // violated under a tiny limit.
    let shapes = (0..100)
        .map(|index| shape(1, index * 10, 0, index * 10 + 10, 1))
        .collect();
    let root = project_with(&layout("chain", shapes));
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "emir.solve",
            "{\"layout\":\"chain\",\"currentDensityLimitAPerUm2\":1e-9}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("nodes").unwrap().as_array().unwrap().len(), 64);
    assert_eq!(
        summary
            .get("violatedBranches")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        32
    );
    // The worst branch is reported, worst first.
    let worst = summary
        .get("violatedBranches")
        .unwrap()
        .as_array()
        .unwrap()
        .first()
        .unwrap()
        .get("emRatio")
        .and_then(JsonValue::as_f64)
        .unwrap();
    assert!((worst - number(summary, "worstEmRatio")).abs() < 1e-3);
    assert!(worst > 1.0);
}

#[test]
fn unknown_layouts_and_missing_projects_map_to_the_documented_codes() {
    let root = project_with(&bar_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(3, "emir.solve", "{\"layout\":\"missing\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001);

    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(4, "emir.solve", "{\"layout\":\"bar\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

#[test]
fn bad_parameters_are_invalid_params() {
    let root = project_with(&bar_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let cases = [
        // Missing layout.
        "{}".to_string(),
        // Bad electrical parameters.
        "{\"layout\":\"bar\",\"supplyVoltage\":-1}".to_string(),
        "{\"layout\":\"bar\",\"supplyVoltage\":\"high\"}".to_string(),
        "{\"layout\":\"bar\",\"loadCurrentA\":-1}".to_string(),
        "{\"layout\":\"bar\",\"currentDensityLimitAPerUm2\":0}".to_string(),
        "{\"layout\":\"bar\",\"temperatureK\":0}".to_string(),
        "{\"layout\":\"bar\",\"temperatureK\":\"hot\"}".to_string(),
        // A net that extraction never produced.
        "{\"layout\":\"bar\",\"supplyNet\":\"VDD\"}".to_string(),
    ];
    let requests: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "emir.solve", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for (response, arguments) in responses.iter().zip(&cases) {
        assert_eq!(error_code(response), -32602, "{arguments}");
    }
}

#[test]
fn persist_writes_the_full_result() {
    let root = project_with(&bar_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            20,
            "emir.solve",
            "{\"layout\":\"bar\",\"persist\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    let run = summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id")
        .to_string();
    assert!(run.starts_with("bar-emir-"), "{run}");
    let path = root.join(".icstudio/emir").join(&run).join("result.json");
    let full = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(full.get("net").and_then(JsonValue::as_str), Some("N$0"));
    assert_eq!(full.get("nodes").unwrap().as_array().unwrap().len(), 2);
    let branches = full.get("branches").unwrap().as_array().unwrap();
    assert_eq!(branches.len(), 1);
    assert!(branches[0].get("currentDensityAPerM2").is_some());
    assert!(full.get("worstEmRatio").is_some());
    // The same inputs produce the same run id.
    let responses = serve(
        &server,
        &[tool_call(
            21,
            "emir.solve",
            "{\"layout\":\"bar\",\"persist\":true}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("persistedRun")
            .and_then(JsonValue::as_str),
        Some(run.as_str())
    );
}
