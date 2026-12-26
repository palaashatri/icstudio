//! Thermal MCP surface: `thermal.solve` steady and transient summaries, the
//! 16-point caps, persisted results, and the documented error codes.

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
        "icstudio-mcp-thermal-{}-{}",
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
        "thermal-demo",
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
fn steady_solve_returns_a_bounded_summary() {
    let root = project_with(&plate_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(1, "thermal.solve", "{\"layout\":\"plate\"}")],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("mode").and_then(JsonValue::as_str),
        Some("steady")
    );
    assert_eq!(
        summary.get("ambient").and_then(JsonValue::as_f64),
        Some(300.15)
    );
    let max_rise = summary
        .get("maxRise")
        .and_then(JsonValue::as_f64)
        .expect("max rise");
    assert!(max_rise > 0.0, "{max_rise}");
    let max_temperature = summary
        .get("maxTemperature")
        .and_then(JsonValue::as_f64)
        .expect("max temperature");
    assert!((max_temperature - 300.15 - max_rise).abs() < 1e-3);
    assert!(summary.get("nodes").and_then(JsonValue::as_i64).unwrap() > 0);
    assert_eq!(summary.get("converged"), Some(&JsonValue::Bool(true)));
    assert!(summary.get("residual").and_then(JsonValue::as_f64).unwrap() <= 1e-8);
    assert!(
        summary
            .get("timePoints")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    let regions = summary.get("regions").unwrap().as_array().unwrap();
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0].get("layer").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(
        regions[0].get("areaUm2").and_then(JsonValue::as_f64),
        Some(100.0)
    );
    // 1e-6 W/um2 * 100 um2.
    assert!(
        (regions[0]
            .get("powerW")
            .and_then(JsonValue::as_f64)
            .unwrap()
            - 1e-4)
            .abs()
            < 1e-15
    );
    assert!(summary.get("persistedRun").is_none());
    // The summary never carries the full field.
    assert!(summary.get("temperatures").is_none());
    assert!(!root.join(".icstudio/thermal").exists());
}

#[test]
fn transient_summary_samples_at_most_sixteen_time_points() {
    let root = project_with(&layout("small", vec![shape(1, 0, 0, 4, 4)]));
    let server = McpServer::new(root.clone(), Some(root));
    // 40 steps of 1e-4 s: one point per step would exceed the cap.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "thermal.solve",
            "{\"layout\":\"small\",\"transient\":{\"timeStep\":1e-4,\"stopTime\":4e-3}}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("mode").and_then(JsonValue::as_str),
        Some("transient")
    );
    let points = summary.get("timePoints").unwrap().as_array().unwrap();
    assert_eq!(points.len(), 16, "sampled time points are capped");
    assert_eq!(points[0].get("time").and_then(JsonValue::as_f64), Some(0.0));
    assert_eq!(
        points
            .last()
            .unwrap()
            .get("time")
            .and_then(JsonValue::as_f64),
        Some(4e-3)
    );
    for point in points {
        assert!(
            point
                .get("maxTemperature")
                .and_then(JsonValue::as_f64)
                .unwrap()
                >= 300.15
        );
    }
    // The temperature rises monotonically under a constant source.
    let maxima: Vec<f64> = points
        .iter()
        .map(|point| {
            point
                .get("maxTemperature")
                .and_then(JsonValue::as_f64)
                .unwrap()
        })
        .collect();
    assert!(maxima.windows(2).all(|pair| pair[1] >= pair[0] - 1e-9));
    assert!(summary.get("maxRise").and_then(JsonValue::as_f64).unwrap() > 0.0);
    assert_eq!(summary.get("converged"), Some(&JsonValue::Bool(true)));
}

#[test]
fn the_region_cap_is_sixteen() {
    // Twenty isolated one-micrometre squares: twenty source regions.
    let shapes = (0..20)
        .map(|index| shape(1, index * 10, 0, index * 10 + 1, 1))
        .collect();
    let root = project_with(&layout("many", shapes));
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(3, "thermal.solve", "{\"layout\":\"many\"}")],
    );
    let summary = structured(&responses[0]);
    let regions = summary.get("regions").unwrap().as_array().unwrap();
    assert_eq!(regions.len(), 16);
    // The first and last region are always sampled.
    assert_eq!(
        regions
            .first()
            .unwrap()
            .get("index")
            .and_then(JsonValue::as_i64),
        Some(0)
    );
    assert_eq!(
        regions
            .last()
            .unwrap()
            .get("index")
            .and_then(JsonValue::as_i64),
        Some(19)
    );
}

#[test]
fn persist_writes_the_full_result_without_a_resource() {
    let root = project_with(&plate_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "thermal.solve",
            "{\"layout\":\"plate\",\"persist\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    let run = summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id")
        .to_string();
    assert!(run.starts_with("plate-thermal-"), "{run}");
    let path = root
        .join(".icstudio/thermal")
        .join(&run)
        .join("result.json");
    let full = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let nodes = summary.get("nodes").and_then(JsonValue::as_i64).unwrap() as usize;
    assert_eq!(
        full.get("temperatures").unwrap().as_array().unwrap().len(),
        nodes
    );
    assert_eq!(full.get("mode").and_then(JsonValue::as_str), Some("steady"));
    assert!(full.get("grid").unwrap().get("zs").is_some());
    // The same inputs produce the same run id.
    let responses = serve(
        &server,
        &[tool_call(
            5,
            "thermal.solve",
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

#[test]
fn persisted_transient_result_is_valid_json() {
    let root = project_with(&layout("small", vec![shape(1, 0, 0, 4, 4)]));
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            8,
            "thermal.solve",
            "{\"layout\":\"small\",\"transient\":{\"timeStep\":1e-4,\"stopTime\":5e-4},\
             \"persist\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    let run = summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id");
    let path = root.join(".icstudio/thermal").join(run).join("result.json");
    let full = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        full.get("mode").and_then(JsonValue::as_str),
        Some("transient")
    );
    let times = full.get("times").unwrap().as_array().unwrap();
    let maxima = full.get("maxTemperature").unwrap().as_array().unwrap();
    assert_eq!(times.len(), maxima.len());
    // t = 0 plus five backward-Euler steps.
    assert_eq!(times.len(), 6);
    let fields = full.get("fields").unwrap().as_array().unwrap();
    let field_times = full.get("fieldTimes").unwrap().as_array().unwrap();
    assert_eq!(fields.len(), field_times.len());
    // Fewer steps than the sample cap: every field is stored.
    assert_eq!(fields.len(), times.len());
    assert_eq!(
        field_times.last().unwrap().as_f64(),
        times.last().unwrap().as_f64()
    );
    assert_eq!(
        full.get("iterationsPerStep")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        5
    );
}

#[test]
fn unknown_layouts_and_missing_projects_map_to_the_documented_codes() {
    let root = project_with(&plate_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(6, "thermal.solve", "{\"layout\":\"missing\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001);

    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(7, "thermal.solve", "{\"layout\":\"plate\"}")],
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
        // Negative and non-numeric power density.
        "{\"layout\":\"plate\",\"powerDensityWPerUm2\":-1}".to_string(),
        "{\"layout\":\"plate\",\"powerDensityWPerUm2\":\"high\"}".to_string(),
        // Zero-thickness, zero-conductivity, and empty layer lists.
        "{\"layout\":\"plate\",\"stack\":{\"layers\":[{\"thicknessUm\":0,\"conductivity\":1}]}}"
            .to_string(),
        "{\"layout\":\"plate\",\"stack\":{\"layers\":[{\"thicknessUm\":1,\"conductivity\":0}]}}"
            .to_string(),
        "{\"layout\":\"plate\",\"stack\":{\"layers\":[]}}".to_string(),
        // Bad ambient and convection.
        "{\"layout\":\"plate\",\"stack\":{\"ambient\":0}}".to_string(),
        "{\"layout\":\"plate\",\"stack\":{\"convection\":-1}}".to_string(),
        // Bad transient controls.
        "{\"layout\":\"plate\",\"transient\":{\"timeStep\":0,\"stopTime\":1}}".to_string(),
        "{\"layout\":\"plate\",\"transient\":{\"timeStep\":1}}".to_string(),
        // A thickness below one database unit of this layout.
        "{\"layout\":\"plate\",\"stack\":{\"layers\":[{\"thicknessUm\":0.1,\"conductivity\":1}]}}"
            .to_string(),
    ];
    let requests: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "thermal.solve", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for (response, arguments) in responses.iter().zip(&cases) {
        assert_eq!(error_code(response), -32602, "{arguments}");
    }
}
