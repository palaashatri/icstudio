//! MCP `fastspice.report`: bounded FastSPICE reports over a stored schematic,
//! the 16-block summary cap, and the documented error codes.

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
        "icstudio-mcp-fastspice-{}-{}",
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

/// A CMOS inverter: VDD/VIN sources and a PMOS/NMOS pair driving `out`.
fn inverter() -> Schematic {
    Schematic::new("inverter")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "0.9")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MP",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vdd", "vdd"]),
                "pmos",
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MN",
                DeviceKind::Mosfet,
                nets(&["out", "in", "0", "0"]),
                "nmos",
            )
            .unwrap(),
        )
        .unwrap()
}

/// `count` electrically separate inverters in one schematic: each has its own
/// supply and input net, so the partitioner sees `count` blocks.
fn inverter_bank(count: usize) -> Schematic {
    let mut schematic = Schematic::new("bank").unwrap();
    for index in 0..count {
        let vdd = format!("vdd{index}");
        let input = format!("in{index}");
        let output = format!("out{index}");
        schematic = schematic
            .with_instance(
                Instance::primitive(
                    format!("VDD{index}"),
                    DeviceKind::VoltageSource,
                    vec![vdd.clone(), "0".to_string()],
                    "1.8",
                )
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    format!("VIN{index}"),
                    DeviceKind::VoltageSource,
                    vec![input.clone(), "0".to_string()],
                    "0.9",
                )
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    format!("MP{index}"),
                    DeviceKind::Mosfet,
                    vec![output.clone(), input.clone(), vdd.clone(), vdd],
                    "pmos",
                )
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    format!("MN{index}"),
                    DeviceKind::Mosfet,
                    vec![output, input, "0".to_string(), "0".to_string()],
                    "nmos",
                )
                .unwrap(),
            )
            .unwrap();
    }
    schematic
}

/// An openable project holding `schematic` at revision 1.
fn project(schematic: &Schematic) -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "fastspice-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, schematic).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

#[test]
fn report_on_a_stored_inverter_is_bounded() {
    let root = project(&inverter());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "fastspice.report",
            "{\"schematic\":\"inverter\"}",
        )],
    );
    let report = structured(&responses[0]);
    assert_eq!(report.get("blocks").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(report.get("crossNets").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(
        report.get("uniqueFingerprints").and_then(JsonValue::as_i64),
        Some(1)
    );
    assert_eq!(
        report.get("repeatedInstances").and_then(JsonValue::as_i64),
        Some(0)
    );
    assert_eq!(report.get("converged"), Some(&JsonValue::Bool(true)));
    assert!(
        report
            .get("maxResidual")
            .and_then(JsonValue::as_f64)
            .unwrap()
            .is_finite()
    );
    let accuracy = report.get("accuracy").expect("accuracy block");
    assert_eq!(
        accuracy.get("mode").and_then(JsonValue::as_str),
        Some("moderate")
    );
    assert_eq!(
        accuracy.get("maxIterations").and_then(JsonValue::as_i64),
        Some(200)
    );
    let summaries = report
        .get("blockSummaries")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert_eq!(
        summaries[0].get("elements").and_then(JsonValue::as_i64),
        Some(4)
    );
    assert_eq!(
        report.get("blockSummariesTruncated"),
        Some(&JsonValue::Bool(false))
    );
}

#[test]
fn report_caps_block_summaries_at_sixteen() {
    let root = project(&inverter_bank(20));
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(2, "fastspice.report", "{\"schematic\":\"bank\"}")],
    );
    let report = structured(&responses[0]);
    assert_eq!(report.get("blocks").and_then(JsonValue::as_i64), Some(20));
    assert_eq!(report.get("crossNets").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(
        report.get("uniqueFingerprints").and_then(JsonValue::as_i64),
        Some(1)
    );
    assert_eq!(
        report.get("repeatedInstances").and_then(JsonValue::as_i64),
        Some(20)
    );
    assert!(
        report
            .get("reusedBlockSolves")
            .and_then(JsonValue::as_i64)
            .unwrap()
            > 0
    );
    let summaries = report
        .get("blockSummaries")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(summaries.len(), 16);
    assert_eq!(
        report.get("blockSummariesTruncated"),
        Some(&JsonValue::Bool(true))
    );
}

#[test]
fn report_honours_the_accuracy_mode() {
    let root = project(&inverter());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "fastspice.report",
            "{\"schematic\":\"inverter\",\"accuracy\":\"conservative\"}",
        )],
    );
    let report = structured(&responses[0]);
    let accuracy = report.get("accuracy").expect("accuracy block");
    assert_eq!(
        accuracy.get("mode").and_then(JsonValue::as_str),
        Some("conservative")
    );
    assert_eq!(
        accuracy.get("maxIterations").and_then(JsonValue::as_i64),
        Some(500)
    );
    assert_eq!(report.get("converged"), Some(&JsonValue::Bool(true)));
}

#[test]
fn report_rejects_bad_parameters() {
    let root = project(&inverter());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(
                4,
                "fastspice.report",
                "{\"schematic\":\"inverter\",\"accuracy\":\"fast\"}",
            ),
            tool_call(5, "fastspice.report", "{}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(error_message(&responses[0]).contains("fast"));
    assert_eq!(error_code(&responses[1]), -32602);
}

#[test]
fn report_of_an_unknown_schematic_is_a_runtime_error() {
    let root = project(&inverter());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            6,
            "fastspice.report",
            "{\"schematic\":\"missing\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(error_message(&responses[0]).contains("missing"));
}

#[test]
fn report_requires_an_active_project() {
    let root = project(&inverter());
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[tool_call(
            7,
            "fastspice.report",
            "{\"schematic\":\"inverter\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}
