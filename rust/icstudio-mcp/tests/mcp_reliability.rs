//! Reliability MCP surface: `reliability.solve` bounded summary, the
//! 16-device cap, the mission-profile path, persisted results, and the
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
        "icstudio-mcp-reliability-{}-{}",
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
        "reliability-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    LayoutStore::save(&root, layout).unwrap();
    root
}

/// One 10 um x 10 um plate.
fn plate_layout() -> Layout {
    layout("plate", vec![shape(1, 0, 0, 10, 10)])
}

#[test]
fn solve_returns_a_bounded_summary() {
    let root = project_with(&plate_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(1, "reliability.solve", "{\"layout\":\"plate\"}")],
    );
    let summary = structured(&responses[0]);
    let devices = summary.get("devices").unwrap().as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0].get("name").and_then(JsonValue::as_str).is_some());
    for key in [
        "deltaVthHciMv",
        "deltaVthBtiMv",
        "deltaVthTotalMv",
        "lifetimeS",
    ] {
        assert!(
            devices[0].get(key).and_then(JsonValue::as_f64).is_some(),
            "{key}"
        );
    }
    assert!(number(summary, "worstDeltaVthMv") > 0.0);
    assert!(number(summary, "worstLifetimeS") > 0.0);
    // Both fractions partition the damage.
    assert!((number(summary, "hciFraction") + number(summary, "btiFraction") - 1.0).abs() < 1e-4);
    // The thermal solve keeps the summary above ambient.
    assert!(number(summary, "maxTemperatureK") >= 300.15);
    assert_eq!(summary.get("converged"), Some(&JsonValue::Bool(true)));
    assert!(summary.get("persistedRun").is_none());
    // The summary never carries the full result.
    assert!(summary.get("worstDevice").is_none());
    assert!(!root.join(".icstudio/reliability").exists());
}

#[test]
fn the_device_cap_is_sixteen() {
    // Twenty isolated one-micrometre squares: twenty nets with one branch.
    let shapes = (0..20)
        .map(|index| shape(1, index * 10, 0, index * 10 + 1, 1))
        .collect();
    let root = project_with(&layout("many", shapes));
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(2, "reliability.solve", "{\"layout\":\"many\"}")],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("devices").unwrap().as_array().unwrap().len(),
        16
    );
    // The worst case is still computed over every device.
    assert!(number(summary, "worstDeltaVthMv") > 0.0);
}

#[test]
fn a_mission_profile_drives_the_aging() {
    let root = project_with(&plate_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "reliability.solve",
            "{\"layout\":\"plate\",\"profile\":[[600,350,1.2,0.9],[1200,360,1.2,1.2]]}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(number(summary, "maxTemperatureK"), 360.0);
    assert_eq!(summary.get("devices").unwrap().as_array().unwrap().len(), 1);
    // A hotter profile is worse.
    let hotter = serve(
        &server,
        &[tool_call(
            4,
            "reliability.solve",
            "{\"layout\":\"plate\",\"profile\":[[600,400,1.2,0.9],[1200,410,1.2,1.2]]}",
        )],
    );
    assert!(number(structured(&hotter[0]), "worstDeltaVthMv") > number(summary, "worstDeltaVthMv"));
}

#[test]
fn unknown_layouts_and_missing_projects_map_to_the_documented_codes() {
    let root = project_with(&plate_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            5,
            "reliability.solve",
            "{\"layout\":\"missing\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);

    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(6, "reliability.solve", "{\"layout\":\"plate\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

#[test]
fn bad_parameters_are_invalid_params() {
    let root = project_with(&plate_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let cases = [
        // Missing layout.
        "{}".to_string(),
        // Bad scalar parameters.
        "{\"layout\":\"plate\",\"temperatureK\":0}".to_string(),
        "{\"layout\":\"plate\",\"temperatureK\":\"hot\"}".to_string(),
        "{\"layout\":\"plate\",\"supplyVoltage\":-1}".to_string(),
        "{\"layout\":\"plate\",\"stressTimeS\":0}".to_string(),
        "{\"layout\":\"plate\",\"vthLimitMv\":0}".to_string(),
        // Bad missions profiles.
        "{\"layout\":\"plate\",\"profile\":\"hot\"}".to_string(),
        "{\"layout\":\"plate\",\"profile\":[[600,350,1.2]]}".to_string(),
        "{\"layout\":\"plate\",\"profile\":[[600,350,1.2,\"high\"]]}".to_string(),
        "{\"layout\":\"plate\",\"profile\":[[600,350,1.2,0.9],[600,350,1.2,0.9]]}".to_string(),
        "{\"layout\":\"plate\",\"profile\":[[600,0,1.2,0.9]]}".to_string(),
        "{\"layout\":\"plate\",\"profile\":[[600,350,1.2,-1]]}".to_string(),
    ];
    let requests: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "reliability.solve", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for (response, arguments) in responses.iter().zip(&cases) {
        assert_eq!(error_code(response), -32602, "{arguments}");
    }
}

#[test]
fn persist_writes_the_full_result() {
    let root = project_with(&plate_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            30,
            "reliability.solve",
            "{\"layout\":\"plate\",\"persist\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    let run = summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id")
        .to_string();
    assert!(run.starts_with("plate-reliability-"), "{run}");
    let path = root
        .join(".icstudio/reliability")
        .join(&run)
        .join("result.json");
    let full = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let devices = full.get("devices").unwrap().as_array().unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0].get("lifetimeS").is_some());
    assert!(full.get("worstLifetimeS").is_some());
    assert!(full.get("maxTemperatureK").is_some());
    // The same inputs produce the same run id.
    let responses = serve(
        &server,
        &[tool_call(
            31,
            "reliability.solve",
            "{\"layout\":\"plate\",\"persist\":true}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("persistedRun")
            .and_then(JsonValue::as_str),
        Some(run.as_str())
    );
}
