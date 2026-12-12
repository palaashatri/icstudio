//! MCP `simulate` companion Verilog-A (`verilogA`): X-spelling binding in
//! netlist mode, the CLI-mirrored mode discipline (refused for a plain
//! stored-schematic run, threaded through the `parameters`-override
//! flattened path), named file/parse/duplicate errors with nothing
//! persisted, argument validation before the active-project check, and
//! the advertised schema.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

const VA_RESISTOR_1K: &str = "\
module va_resistor(p, n);
  parameter real r = 1k;
  analog begin
    I(p,n) <+ V(p,n) / r;
  end
endmodule
";

const VA_RESISTOR_2K: &str = "\
module va_resistor(p, n);
  parameter real r = 2k;
  analog begin
    I(p,n) <+ V(p,n) / r;
  end
endmodule
";

/// `V1 in 0 10`, the Verilog-A resistor `X1 in out va_resistor`, and a
/// 1k resistor to ground divide 10 V onto `out` (5 V with the 1k module,
/// 10/3 V with the 2k module).
const VA_DIVIDER_NETLIST: &str = "\
va_divider
.subckt va_divider in out
V1 in 0 10
X1 in out va_resistor
R2 out 0 1k
.ends va_divider
";

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-simulate-veriloga-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// V1 drives `in`; R1/R2 divide it onto `out`, taking their values from
/// the schematic parameters `rval`/`r2val` (both `1k`): the output is
/// 0.5 by default and one third with `rval=2k`.
fn parameterized_divider() -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_parameter("r2val", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "r2val").unwrap(),
        )
        .unwrap()
}

/// A stored parameterized divider at revision 1 inside an openable project.
fn divider_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "simulate-veriloga-demo",
        icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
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

fn run_id(summary: &JsonValue) -> &str {
    summary
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("run id")
}

/// Netlist mode binds the companion module through the X-spelling: the
/// 1k module divides 10 V to 5 V, the 2k module to 10/3 V, and the two
/// runs carry different identities; without the companion file the same
/// netlist keeps the historical flatten-first error.
#[test]
fn netlist_simulate_verilog_a_binds_x_spelling_analytically() {
    let root = divider_project();
    std::fs::write(root.join("va_resistor.va"), VA_RESISTOR_1K).unwrap();
    std::fs::write(root.join("va_resistor_2k.va"), VA_RESISTOR_2K).unwrap();
    std::fs::write(root.join("va_divider.spice"), VA_DIVIDER_NETLIST).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            1,
            "simulate",
            "{\"netlist\":\"va_divider.spice\",\"analysis\":\"op\",\
             \"verilogA\":[\"va_resistor.va\"]}",
        )],
    );
    let summary = structured(&responses[0]);
    let output = node_voltage(summary, "out");
    assert!((output - 5.0).abs() < 1e-6, "output {output}");
    let one_k_run = run_id(summary).to_string();
    assert!(one_k_run.starts_with("va_divider-op-"), "{one_k_run}");

    // A different module source folds a different run identity.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "simulate",
            "{\"netlist\":\"va_divider.spice\",\"analysis\":\"op\",\
             \"verilogA\":[\"va_resistor_2k.va\"]}",
        )],
    );
    let summary = structured(&responses[0]);
    let output = node_voltage(summary, "out");
    // The summary renders six significant digits (3.33333), so the
    // tolerance is absolute at that scale.
    assert!((output - 10.0 / 3.0).abs() < 1e-4, "output {output}");
    assert_ne!(run_id(summary), one_k_run);

    // Without the companion file the X instance is unbound, exactly as
    // before the registry existed.
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "simulate",
            "{\"netlist\":\"va_divider.spice\",\"analysis\":\"op\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("subcircuit"),
        "{}",
        error_message(&responses[0])
    );

    let _ = std::fs::remove_dir_all(root);
}

/// Missing, unparsable, and duplicate companion files are named `-32001`
/// errors raised before simulation: with `persist:true` nothing is
/// stored for any of them.
#[test]
fn netlist_simulate_verilog_a_file_errors_persist_nothing() {
    let root = divider_project();
    std::fs::write(root.join("va_resistor.va"), VA_RESISTOR_1K).unwrap();
    std::fs::write(root.join("va_resistor_copy.va"), VA_RESISTOR_1K).unwrap();
    std::fs::write(root.join("bad.va"), "this is not verilog-a\n").unwrap();
    std::fs::write(root.join("va_divider.spice"), VA_DIVIDER_NETLIST).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let cases = [
        (
            "{\"netlist\":\"va_divider.spice\",\"analysis\":\"op\",\"persist\":true,\
             \"verilogA\":[\"missing.va\"]}",
            "cannot read Verilog-A file 'missing.va'",
        ),
        (
            "{\"netlist\":\"va_divider.spice\",\"analysis\":\"op\",\"persist\":true,\
             \"verilogA\":[\"bad.va\"]}",
            "invalid Verilog-A file 'bad.va':",
        ),
        (
            "{\"netlist\":\"va_divider.spice\",\"analysis\":\"op\",\"persist\":true,\
             \"verilogA\":[\"va_resistor.va\",\"va_resistor_copy.va\"]}",
            "duplicate Verilog-A module 'va_resistor'",
        ),
    ];
    for (index, (arguments, expected)) in cases.iter().enumerate() {
        let responses = serve(
            &server,
            &[tool_call(index as u64 + 1, "simulate", arguments)],
        );
        assert_eq!(error_code(&responses[0]), -32001, "{arguments}");
        assert!(
            error_message(&responses[0]).contains(expected),
            "{}",
            error_message(&responses[0])
        );
        // Nothing persisted on failure: no results directory at all.
        assert!(
            !root.join(".icstudio/results").exists(),
            "failed verilogA run persisted a result set ({arguments})"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// The CLI discipline pinned: a plain stored-schematic run refuses
/// `verilogA` with a named `-32602` (an empty `parameters` object is
/// still a plain run), while an empty `verilogA` array counts as absent.
#[test]
fn schematic_simulate_verilog_a_is_refused() {
    let root = divider_project();
    std::fs::write(root.join("va_resistor.va"), VA_RESISTOR_1K).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\
                 \"verilogA\":[\"va_resistor.va\"]}",
            ),
            tool_call(
                2,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":{},\
                 \"verilogA\":[\"va_resistor.va\"]}",
            ),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32602, "{response:?}");
        assert!(
            error_message(response).contains("verilogA"),
            "{}",
            error_message(response)
        );
        assert!(
            error_message(response).contains("cannot be used with 'name' alone"),
            "{}",
            error_message(response)
        );
    }

    // An empty array is absent, as on the CLI: the plain run succeeds.
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\",\"verilogA\":[]}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(node_voltage(summary, "out"), 0.5);

    let _ = std::fs::remove_dir_all(root);
}

/// The `parameters`-override path flattens to a netlist, so (as on the
/// CLI) `verilogA` threads through it: the overridden analytic value is
/// unchanged and the registry folds into the run identity, which differs
/// from the same run without `verilogA`.
#[test]
fn parameters_simulate_verilog_a_threads_analytically() {
    let root = divider_project();
    std::fs::write(root.join("va_resistor.va"), VA_RESISTOR_1K).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            1,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":{\"rval\":\"2k\"}}",
        )],
    );
    let summary = structured(&responses[0]);
    let output = node_voltage(summary, "out");
    assert!((output - 1.0 / 3.0).abs() < 1e-6, "output {output}");
    let plain_run = run_id(summary).to_string();

    let responses = serve(
        &server,
        &[tool_call(
            2,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":{\"rval\":\"2k\"},\
             \"verilogA\":[\"va_resistor.va\"]}",
        )],
    );
    let summary = structured(&responses[0]);
    let output = node_voltage(summary, "out");
    assert!((output - 1.0 / 3.0).abs() < 1e-6, "output {output}");
    assert!(
        run_id(summary).starts_with("divider-op-"),
        "{}",
        run_id(summary)
    );
    assert_ne!(run_id(summary), plain_run);

    // The stored schematic is untouched by the threaded run.
    assert_eq!(
        SchematicStore::open(&root, "divider").unwrap().revision(),
        1
    );
    let _ = std::fs::remove_dir_all(root);
}

/// Wrong-typed `verilogA` values and escaping companion paths are
/// `-32602` naming `verilogA`, checked before the active-project
/// `-32003`; a well-shaped call without an active project still reports
/// `-32003`.
#[test]
fn simulate_verilog_a_bad_types_precede_active_project() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let bad_bodies = [
        "{\"netlist\":\"d.spice\",\"analysis\":\"op\",\"verilogA\":\"va.va\"}",
        "{\"netlist\":\"d.spice\",\"analysis\":\"op\",\"verilogA\":[123]}",
        "{\"netlist\":\"d.spice\",\"analysis\":\"op\",\"verilogA\":[null]}",
        "{\"netlist\":\"d.spice\",\"analysis\":\"op\",\"verilogA\":42}",
        "{\"netlist\":\"d.spice\",\"analysis\":\"op\",\"verilogA\":[\"../outside.va\"]}",
        "{\"netlist\":\"d.spice\",\"analysis\":\"op\",\"verilogA\":[\"/etc/passwd\"]}",
        "{\"netlist\":\"d.spice\",\"analysis\":\"op\",\"verilogA\":[\"\"]}",
    ];
    let requests: Vec<String> = bad_bodies
        .iter()
        .enumerate()
        .map(|(index, body)| tool_call(index as u64 + 1, "simulate", body))
        .collect();
    let responses = serve(&server, &requests);
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "case {index}: {response:?}");
        assert!(
            error_message(response).contains("verilogA"),
            "case {index}: {}",
            error_message(response)
        );
    }

    // Well-shaped but no active project: the neighbour `-32003` fires.
    let responses = serve(
        &server,
        &[tool_call(
            99,
            "simulate",
            "{\"netlist\":\"d.spice\",\"analysis\":\"op\",\"verilogA\":[\"va.va\"]}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003, "{responses:?}");
    let _ = std::fs::remove_dir_all(root);
}

/// `tools/list` advertises the optional `verilogA` array-of-string
/// property on `simulate`, with the annotations unchanged.
#[test]
fn simulate_schema_advertises_verilog_a() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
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
    let simulate = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("simulate"))
        .expect("simulate tool");
    let properties = simulate
        .get("inputSchema")
        .unwrap()
        .get("properties")
        .unwrap();
    let verilog_a = properties.get("verilogA").expect("verilogA property");
    assert_eq!(
        verilog_a.get("type").and_then(JsonValue::as_str),
        Some("array")
    );
    assert_eq!(
        verilog_a
            .get("items")
            .and_then(|items| items.get("type"))
            .and_then(JsonValue::as_str),
        Some("string")
    );
    let description = verilog_a
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("verilogA description");
    assert!(description.contains("X-spelling"), "{description}");
    let tool_description = simulate
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("simulate description");
    assert!(tool_description.contains("verilogA"), "{tool_description}");
    assert!(
        tool_description.contains("X-spelling"),
        "{tool_description}"
    );
    let annotations = simulate.get("annotations").expect("simulate annotations");
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        annotations.get("destructiveHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("idempotentHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(
        annotations.get("openWorldHint"),
        Some(&JsonValue::Bool(false))
    );
    let _ = std::fs::remove_dir_all(root);
}
