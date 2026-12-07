//! M2 MCP write surface: tools/list, schematic patch dry-run/commit/stale
//! revision, and bounded op/dc simulation summaries.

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
        "icstudio-mcp-m2-{}-{}",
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
        .expect("successful result")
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

/// V1 drives `in`; R1/R2 divide it onto `out`.
fn divider() -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "1k").unwrap(),
        )
        .unwrap()
}

/// A stored divider at revision 1.
fn divider_project() -> PathBuf {
    let root = unique_temp();
    let saved = SchematicStore::save(&root, 0, &divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

#[test]
fn tools_list_advertises_the_m2_surface_after_the_recorded_tools() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool.get("name"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(names[0], "capability.report");
    assert_eq!(names[1], "project.inspect");
    assert_eq!(
        &names[2..],
        ["schematic.inspect", "schematic.patch", "simulate"]
    );
    for tool in &tools[2..] {
        assert!(matches!(
            tool.get("inputSchema"),
            Some(JsonValue::Object(_))
        ));
    }
}

#[test]
fn patch_dry_run_previews_without_writing() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = "{\"name\":\"divider\",\"expectedRevision\":1,\"dryRun\":true,\
\"operations\":[{\"op\":\"add_port\",\"name\":\"extra\"}]}";
    let responses = serve(&server, &[tool_call(2, "schematic.patch", arguments)]);
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("dryRun").unwrap(), &JsonValue::Bool(true));
    assert_eq!(summary.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(summary.get("nextRevision").unwrap().as_i64(), Some(2));
    assert_eq!(
        summary.get("describe").unwrap().as_str(),
        Some("1 operations: add_port x1")
    );
    let netlist = summary.get("netlist").unwrap();
    assert_eq!(netlist.get("top").unwrap().as_str(), Some("divider"));
    assert_eq!(netlist.get("truncated").unwrap(), &JsonValue::Bool(false));

    // No write happened.
    let stored = SchematicStore::open(&root, "divider").unwrap();
    assert_eq!(stored.revision(), 1);
    assert_eq!(stored.ports(), ["in", "out"]);
}

#[test]
fn patch_commit_advances_the_revision() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = "{\"name\":\"divider\",\"expectedRevision\":1,\
\"operations\":[{\"op\":\"add_port\",\"name\":\"extra\"},\
{\"op\":\"set_instance_parameter\",\"instance\":\"R1\",\"name\":\"w\",\"value\":\"2u\"}]}";
    let responses = serve(&server, &[tool_call(3, "schematic.patch", arguments)]);
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("dryRun").unwrap(), &JsonValue::Bool(false));
    assert_eq!(summary.get("revision").unwrap().as_i64(), Some(2));
    assert_eq!(
        summary.get("describe").unwrap().as_str(),
        Some("2 operations: add_port x1, set_instance_parameter x1")
    );

    let stored = SchematicStore::open(&root, "divider").unwrap();
    assert_eq!(stored.revision(), 2);
    assert!(stored.ports().contains(&"extra".to_string()));
    assert_eq!(
        stored.instances()["R1"]
            .parameters()
            .get("w")
            .map(String::as_str),
        Some("2u")
    );
}

#[test]
fn stale_patch_commit_is_a_revision_conflict() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // Move the stored schematic to revision 2 first.
    let saved = SchematicStore::save(&root, 1, &divider().with_port("first").unwrap()).unwrap();
    assert_eq!(saved.revision(), 2);

    let arguments = "{\"name\":\"divider\",\"expectedRevision\":1,\
\"operations\":[{\"op\":\"add_port\",\"name\":\"second\"}]}";
    let responses = serve(&server, &[tool_call(4, "schematic.patch", arguments)]);
    assert_eq!(error_code(&responses[0]), -32004);
    let message = responses[0]
        .get("error")
        .unwrap()
        .get("message")
        .unwrap()
        .as_str()
        .unwrap();
    assert!(
        message.contains("revision conflict: expected 1, current 2"),
        "{message}"
    );
    // The stale patch changed nothing.
    assert_eq!(
        SchematicStore::open(&root, "divider").unwrap().revision(),
        2
    );
}

#[test]
fn simulate_op_returns_bounded_node_voltages() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = "{\"name\":\"divider\",\"analysis\":\"op\"}";
    let responses = serve(&server, &[tool_call(5, "simulate", arguments)]);
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("analysis").unwrap().as_str(), Some("op"));
    let nodes = summary.get("nodeVoltages").unwrap().as_array().unwrap();
    assert!(nodes.len() <= 64);
    let voltage = |name: &str| {
        nodes
            .iter()
            .find(|entry| entry.get("node").unwrap().as_str() == Some(name))
            .and_then(|entry| entry.get("voltage"))
            .and_then(JsonValue::as_f64)
            .unwrap()
    };
    assert_eq!(voltage("in"), 1.0);
    assert_eq!(voltage("out"), 0.5);
}

#[test]
fn simulate_dc_summarizes_the_swept_source_node() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = "{\"name\":\"divider\",\"analysis\":\"dc\",\"source\":\"V_V1\",\
\"start\":0,\"stop\":2,\"step\":1}";
    let responses = serve(&server, &[tool_call(6, "simulate", arguments)]);
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("analysis").unwrap().as_str(), Some("dc"));
    assert_eq!(summary.get("points").unwrap().as_i64(), Some(3));
    assert_eq!(summary.get("source").unwrap().as_str(), Some("V_V1"));
    let output = summary.get("output").unwrap();
    assert_eq!(output.get("min").unwrap().as_f64(), Some(0.0));
    assert_eq!(output.get("max").unwrap().as_f64(), Some(2.0));
    assert_eq!(output.get("final").unwrap().as_f64(), Some(2.0));
}

#[test]
fn simulate_op_caps_node_voltages_at_64_nodes() {
    let root = unique_temp();
    let mut chain = Schematic::new("chain")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap();
    let mut previous = "in".to_string();
    for index in 0..70 {
        let next = format!("n{index}");
        chain = chain
            .with_instance(
                Instance::primitive(
                    format!("R{index}"),
                    DeviceKind::Resistor,
                    vec![previous, next.clone()],
                    "1k",
                )
                .unwrap(),
            )
            .unwrap();
        previous = next;
    }
    chain = chain
        .with_instance(
            Instance::primitive(
                "R70",
                DeviceKind::Resistor,
                vec![previous, "0".to_string()],
                "1k",
            )
            .unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &chain).unwrap();

    let server = McpServer::new(root.clone(), Some(root));
    let arguments = "{\"name\":\"chain\",\"analysis\":\"op\"}";
    let responses = serve(&server, &[tool_call(7, "simulate", arguments)]);
    let nodes = structured(&responses[0])
        .get("nodeVoltages")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(nodes.len(), 64);
}

/// V1 drives `in`; M1 is a diode-connected MOSFET of `model`.
fn diode_connected_mosfet(model: &str) -> Schematic {
    Schematic::new("amp")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "M1",
                DeviceKind::Mosfet,
                nets(&["in", "in", "0", "0"]),
                model,
            )
            .unwrap(),
        )
        .unwrap()
}

fn node_voltage(summary: &JsonValue, node: &str) -> f64 {
    summary
        .get("nodeVoltages")
        .expect("node voltages")
        .as_array()
        .expect("node voltage array")
        .iter()
        .find(|entry| entry.get("node").unwrap().as_str() == Some(node))
        .and_then(|entry| entry.get("voltage"))
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("node '{node}' has no voltage"))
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

#[test]
fn simulate_uses_the_default_package() {
    let root = unique_temp();
    SchematicStore::save(&root, 0, &diode_connected_mosfet("nmos")).unwrap();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            21,
            "simulate",
            "{\"name\":\"amp\",\"analysis\":\"op\"}",
        )],
    );
    assert_eq!(node_voltage(structured(&responses[0]), "in"), 1.0);
}

#[test]
fn simulate_accepts_the_gf180_style_package() {
    let root = unique_temp();
    SchematicStore::save(&root, 0, &diode_connected_mosfet("nmos")).unwrap();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            22,
            "simulate",
            "{\"name\":\"amp\",\"analysis\":\"op\",\"package\":\"gf180_style\"}",
        )],
    );
    assert_eq!(node_voltage(structured(&responses[0]), "in"), 1.0);
}

#[test]
fn simulate_rejects_an_unknown_package() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            23,
            "simulate",
            "{\"name\":\"amp\",\"analysis\":\"op\",\"package\":\"acme\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(error_message(&responses[0]).contains("acme"));
}

#[test]
fn simulate_rejects_an_unknown_device_model() {
    let root = unique_temp();
    SchematicStore::save(&root, 0, &diode_connected_mosfet("nope")).unwrap();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            24,
            "simulate",
            "{\"name\":\"amp\",\"analysis\":\"op\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(error_message(&responses[0]).contains("nope"));
}

#[test]
fn errors_map_to_the_documented_codes() {
    let root = unique_temp();
    // No active project.
    let server = McpServer::new(root.clone(), None);
    let arguments = "{\"name\":\"divider\",\"analysis\":\"op\"}";
    let responses = serve(&server, &[tool_call(8, "simulate", arguments)]);
    assert_eq!(error_code(&responses[0]), -32003);

    // Active project, but the schematic does not exist.
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(9, "schematic.inspect", "{\"name\":\"missing\"}"),
            tool_call(
                10,
                "schematic.patch",
                "{\"expectedRevision\":0,\"operations\":[]}",
            ),
            tool_call(11, "simulate", "{\"name\":\"x\",\"analysis\":\"ac\"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert_eq!(error_code(&responses[1]), -32602);
    assert_eq!(error_code(&responses[2]), -32602);
}
