//! EM-3D MCP surface: the `em3d.solve` bounded summary, the grid/step caps,
//! invalid parameters, and persistence with the documented error codes.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::ProjectStore;

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-em3d-{}-{}",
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

fn integers(summary: &JsonValue, key: &str) -> Vec<i64> {
    summary
        .get(key)
        .unwrap_or_else(|| panic!("{key}"))
        .as_array()
        .unwrap_or_else(|| panic!("{key} array"))
        .iter()
        .map(|value| value.as_i64().expect("integer"))
        .collect()
}

fn server_without_project() -> McpServer {
    McpServer::new(unique_temp(), None)
}

fn project() -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "em3d-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    root
}

#[test]
fn a_one_dimensional_vacuum_run_returns_a_bounded_summary() {
    let server = server_without_project();
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "em3d.solve",
            "{\"grid\":[32,4,4],\"source\":{\"component\":\"ey\",\"position\":[16,2,2]},\
             \"probes\":[[24,2,2]],\"frequencies\":[1000000000],\"steps\":200}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(integers(summary, "grid"), vec![32, 4, 4]);
    assert!(summary.get("dt").unwrap().as_f64().unwrap() > 0.0);
    assert_eq!(summary.get("courant").unwrap().as_f64(), Some(0.5));
    assert_eq!(summary.get("steps").unwrap().as_i64(), Some(200));
    assert_eq!(summary.get("probeCount").unwrap().as_i64(), Some(1));
    let peaks = summary.get("resonancePeaks").unwrap().as_array().unwrap();
    assert!(!peaks.is_empty());
    assert!(peaks.len() <= 16);
    for peak in peaks {
        assert!(peak.get("frequencyHz").unwrap().as_f64().unwrap() > 0.0);
        assert!(peak.get("magnitude").unwrap().as_f64().unwrap() >= 0.0);
    }
    let impedance = summary
        .get("impedanceAtFrequencies")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(impedance.len(), 1);
    assert_eq!(
        impedance[0].get("frequencyHz").unwrap().as_f64(),
        Some(1.0e9)
    );
    assert!(impedance[0].get("magnitude").unwrap().as_f64().unwrap() > 0.0);
    assert!(
        impedance[0]
            .get("phaseDeg")
            .unwrap()
            .as_f64()
            .unwrap()
            .is_finite()
    );
    assert!(summary.get("energyInitial").unwrap().as_f64().unwrap() > 0.0);
    assert!(summary.get("energyFinal").unwrap().as_f64().unwrap() > 0.0);
    assert_eq!(summary.get("stable"), Some(&JsonValue::Bool(true)));
}

#[test]
fn the_grid_and_step_caps_are_enforced() {
    let server = server_without_project();
    let responses = serve(
        &server,
        &[
            // 64^3 = 262144 cells, over the 32768 cap.
            tool_call(2, "em3d.solve", "{\"grid\":[64,64,64],\"steps\":4}"),
            tool_call(3, "em3d.solve", "{\"grid\":[1,4,4],\"steps\":4}"),
            tool_call(4, "em3d.solve", "{\"grid\":[8,8],\"steps\":4}"),
            tool_call(5, "em3d.solve", "{\"grid\":[8,8,8],\"steps\":0}"),
            tool_call(6, "em3d.solve", "{\"grid\":[8,8,8],\"steps\":5000}"),
            tool_call(7, "em3d.solve", "{}"),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32602);
    }
}

#[test]
fn bad_courant_source_and_frequency_parameters_are_invalid() {
    let server = server_without_project();
    let responses = serve(
        &server,
        &[
            tool_call(8, "em3d.solve", "{\"grid\":[8,8,8],\"courant\":0}"),
            tool_call(9, "em3d.solve", "{\"grid\":[8,8,8],\"courant\":2}"),
            tool_call(10, "em3d.solve", "{\"grid\":[8,8,8],\"courant\":-1}"),
            tool_call(
                11,
                "em3d.solve",
                "{\"grid\":[8,8,8],\"source\":{\"component\":\"hx\",\"position\":[1,1,1]}}",
            ),
            tool_call(
                12,
                "em3d.solve",
                "{\"grid\":[8,8,8],\"source\":{\"component\":\"foo\",\"position\":[1,1,1]}}",
            ),
            tool_call(
                13,
                "em3d.solve",
                "{\"grid\":[8,8,8],\"source\":{\"component\":\"ey\",\"position\":[99,0,0]}}",
            ),
            tool_call(14, "em3d.solve", "{\"grid\":[8,8,8],\"probes\":[[99,0,0]]}"),
            tool_call(15, "em3d.solve", "{\"grid\":[8,8,8],\"frequencies\":[0]}"),
            tool_call(
                16,
                "em3d.solve",
                "{\"grid\":[8,8,8],\"cellsPerWavelength\":0}",
            ),
            tool_call(
                17,
                "em3d.solve",
                "{\"grid\":[8,8,8],\"cellsPerWavelength\":100}",
            ),
            tool_call(
                18,
                "em3d.solve",
                "{\"grid\":[8,8,8],\"source\":{\"component\":\"ey\",\"position\":[1,1,1],\"extra\":1}}",
            ),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32602);
    }
}

#[test]
fn persist_writes_the_full_json_deterministically() {
    let root = project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let request = tool_call(
        19,
        "em3d.solve",
        "{\"grid\":[8,8,8],\"steps\":64,\"persist\":true}",
    );
    let responses = serve(&server, std::slice::from_ref(&request));
    let summary = structured(&responses[0]);
    let run = summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id")
        .to_string();
    assert!(run.starts_with("em3d-"), "{run}");
    let path = root.join(".icstudio/em3d").join(&run).join("result.json");
    let full = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(integers(&full, "grid"), vec![8, 8, 8]);
    assert_eq!(full.get("steps").unwrap().as_i64(), Some(64));
    assert!(full.get("parameters").unwrap().as_str().is_some());
    // The same inputs produce the same run id.
    let responses = serve(&server, &[request]);
    assert_eq!(
        structured(&responses[0])
            .get("persistedRun")
            .and_then(JsonValue::as_str),
        Some(run.as_str())
    );
    // Without an active project, persist is rejected.
    let server = server_without_project();
    let responses = serve(
        &server,
        &[tool_call(
            20,
            "em3d.solve",
            "{\"grid\":[8,8,8],\"steps\":64,\"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}
