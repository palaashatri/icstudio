//! MCP `rf.sparams`: bounded S-parameter summaries over a stored schematic,
//! uniform-stride sampling, and the documented error codes.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-rf-{}-{}",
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

fn error_message(response: &JsonValue) -> &str {
    response
        .get("error")
        .expect("error response")
        .get("message")
        .expect("error message")
        .as_str()
        .expect("string message")
}

fn number(value: &JsonValue, key: &str) -> f64 {
    value
        .get(key)
        .unwrap_or_else(|| panic!("field '{key}': {value:?}"))
        .as_f64()
        .unwrap_or_else(|| panic!("field '{key}' is a number: {value:?}"))
}

/// A stored series 50-ohm two-port: port 1 at `in`, port 2 at `out`.
fn series_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "rf-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    let schematic = Schematic::new("series")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "50").unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &schematic).unwrap();
    root
}

#[test]
fn sparams_returns_a_bounded_summary_of_a_stored_resistive_fixture() {
    let root = series_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "rf.sparams",
            "{\"schematic\":\"series\",\"port1\":[\"in\",\"0\"],\"port2\":[\"out\",\"0\"],\
\"start\":1000,\"stop\":1000000,\"points\":5}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("schematic").unwrap().as_str(), Some("series"));
    assert_eq!(number(summary, "z0"), 50.0);
    assert_eq!(number(summary, "start"), 1000.0);
    assert_eq!(number(summary, "stop"), 1_000_000.0);
    assert_eq!(summary.get("points").unwrap().as_i64(), Some(5));
    assert_eq!(summary.get("sampled").unwrap().as_i64(), Some(5));

    let samples = summary.get("samples").unwrap().as_array().unwrap();
    assert_eq!(samples.len(), 5);
    assert_eq!(number(&samples[0], "frequency"), 1000.0);
    assert_eq!(number(&samples[4], "frequency"), 1_000_000.0);
    for sample in samples {
        // 50 ohm series in a 50 ohm system: S11 = S22 = 1/3, S21 = S12 = 2/3.
        assert!((number(sample, "s11") - 1.0 / 3.0).abs() < 1e-5);
        assert!((number(sample, "s22") - 1.0 / 3.0).abs() < 1e-5);
        assert!((number(sample, "s21") - 2.0 / 3.0).abs() < 1e-5);
        assert!((number(sample, "s12") - 2.0 / 3.0).abs() < 1e-5);
    }

    let worst = summary.get("worstCase").unwrap();
    // A resistive network is reciprocal but lossy, so unitarity is far from 1.
    assert!(number(worst, "reciprocity") < 1e-5);
    assert!(number(worst, "unitarity") > 0.4);
}

#[test]
fn sparams_samples_at_most_sixteen_frequencies_including_endpoints() {
    let root = series_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "rf.sparams",
            "{\"schematic\":\"series\",\"port1\":[\"in\",\"0\"],\"port2\":[\"out\",\"0\"],\
\"start\":1000,\"stop\":1000000,\"points\":100}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("points").unwrap().as_i64(), Some(100));
    assert_eq!(summary.get("sampled").unwrap().as_i64(), Some(16));
    let samples = summary.get("samples").unwrap().as_array().unwrap();
    assert_eq!(samples.len(), 16);
    assert_eq!(number(&samples[0], "frequency"), 1000.0);
    assert_eq!(number(&samples[15], "frequency"), 1_000_000.0);
    // Uniform stride over the log-spaced sweep: the k-th sample sits at the
    // rounded ideal index k * (points - 1) / (kept - 1) of 100 points.
    let span = (1_000_000.0f64 / 1000.0).ln();
    for (k, sample) in samples.iter().enumerate() {
        let position = (number(sample, "frequency") / 1000.0).ln() / span * 99.0;
        let ideal = (k as f64 * 99.0 / 15.0).round();
        assert!(
            (position - ideal).abs() < 1e-3,
            "sample {k}: {position} vs {ideal}"
        );
    }
}

#[test]
fn sparams_of_a_stored_thru_is_transparent() {
    let root = unique_temp();
    let schematic = Schematic::new("thru")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive(
                "VTHRU",
                DeviceKind::VoltageSource,
                nets(&["in", "out"]),
                "0",
            )
            .unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &schematic).unwrap();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            30,
            "rf.sparams",
            "{\"schematic\":\"thru\",\"port1\":[\"in\",\"0\"],\"port2\":[\"out\",\"0\"],\
\"start\":1000,\"stop\":1000,\"points\":1}",
        )],
    );
    let summary = structured(&responses[0]);
    let samples = summary.get("samples").unwrap().as_array().unwrap();
    assert_eq!(samples.len(), 1);
    assert!((number(&samples[0], "s21") - 1.0).abs() < 1e-6);
    assert!(number(&samples[0], "s11") < 1e-6);
    assert!(number(summary.get("worstCase").unwrap(), "unitarity") < 1e-6);
}

#[test]
fn sparams_rejects_bad_parameters() {
    let root = series_project();
    let server = McpServer::new(root.clone(), Some(root));
    let requests = [
        // Port array of the wrong length.
        "{\"schematic\":\"series\",\"port1\":[\"in\"],\"port2\":[\"out\",\"0\"]}",
        // Port naming the same net twice.
        "{\"schematic\":\"series\",\"port1\":[\"in\",\"in\"],\"port2\":[\"out\",\"0\"]}",
        // Unknown net.
        "{\"schematic\":\"series\",\"port1\":[\"nope\",\"0\"],\"port2\":[\"out\",\"0\"]}",
        // Duplicate ports.
        "{\"schematic\":\"series\",\"port1\":[\"in\",\"0\"],\"port2\":[\"in\",\"0\"]}",
        // Non-positive reference impedance.
        "{\"schematic\":\"series\",\"port1\":[\"in\",\"0\"],\"port2\":[\"out\",\"0\"],\"z0\":0}",
        // Inverted sweep.
        "{\"schematic\":\"series\",\"port1\":[\"in\",\"0\"],\"port2\":[\"out\",\"0\"],\
\"start\":1000000,\"stop\":1000}",
        // Over the point cap.
        "{\"schematic\":\"series\",\"port1\":[\"in\",\"0\"],\"port2\":[\"out\",\"0\"],\"points\":513}",
    ];
    let calls: Vec<String> = requests
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "rf.sparams", arguments))
        .collect();
    let responses = serve(&server, &calls);
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(
            error_code(response),
            -32602,
            "request {index}: {response:?}"
        );
    }
}

#[test]
fn sparams_reports_an_unknown_schematic() {
    let root = series_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            20,
            "rf.sparams",
            "{\"schematic\":\"missing\",\"port1\":[\"in\",\"0\"],\"port2\":[\"out\",\"0\"]}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(error_message(&responses[0]).contains("missing"));
}

#[test]
fn sparams_requires_an_active_project() {
    let root = series_project();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[tool_call(
            21,
            "rf.sparams",
            "{\"schematic\":\"series\",\"port1\":[\"in\",\"0\"],\"port2\":[\"out\",\"0\"]}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}
