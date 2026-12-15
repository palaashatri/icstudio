//! M2 MCP write surface: tools/list, schematic patch dry-run/commit/stale
//! revision, bounded op/dc simulation summaries, persisted results, and the
//! bounded result resources.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_results::{ResultSet, ResultStore, RunManifest, Signal};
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

/// V1 drives `in`; R1/R2 divide it onto `out`, taking their values from
/// the schematic parameters `rval`/`r2val` (both `1k`): the output is 0.5
/// by default and one third with `rval=2k`.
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
fn parameterized_divider_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "parameterized-divider-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

/// A stored divider at revision 1 inside an openable project.
fn divider_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "divider-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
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
        [
            "schematic.create",
            "schematic.inspect",
            "schematic.patch",
            "simulate",
            "drc.run",
            "lvs.run",
            "pex.run",
            "layout.create",
            "layout.inspect",
            "layout.patch",
            "agent.recipe",
            "rf.sparams",
            "fastspice.report",
            "digital.simulate",
            "em.extract",
            "branch.create",
            "branch.list",
            "branch.compare",
            "review.package",
            "job.status",
            "job.cancel",
            "thermal.solve",
            "emir.solve",
            "reliability.solve",
            "photonics.solve",
            "pex.field",
            "em3d.solve",
            "tapeout.package",
            "tapeout.verify",
            "waveform.import_vcd",
            "waveform.import_fst",
            "waveform.export_vcd",
            "waveform.export_fst",
            "waveform.export",
            "waveform.stats",
            "layout.export",
            "layout.import",
            "layout.route",
            "layout.attachTechnology",
            "layout.detachTechnology",
            "schematic.import",
            "schematic.export",
            "symbol.generate",
            "lef.inspect",
            "lef.emit",
            "lef.technology",
            "technology.list",
            "technology.show",
            "technology.import",
            "technology.export",
            "technology.update",
            "technology.attached",
            "technology.attach",
            "technology.detach",
            "technology.canonicalize",
            "pdk.importSymbols",
            "experiment.corners",
            "experiment.montecarlo",
            "experiment.optimize",
            "experiment.sensitivity",
            "experiment.yield",
            "experiment.list",
            "experiment.show",
            "experiment.save",
            "experiment.delete",
            "experiment.run",
            "experiment.history",
            "experiment.check",
            "project.copyLibrary",
            "project.renameLibrary",
            "project.deleteLibrary",
            "project.copyCell",
            "project.renameCell",
            "project.deleteCell",
            "project.copyView",
            "project.renameView",
            "project.deleteView",
            "library.attachTechnology",
            "library.detachTechnology",
            "library.attachedTechnology"
        ]
    );
    for tool in &tools[2..] {
        assert!(matches!(
            tool.get("inputSchema"),
            Some(JsonValue::Object(_))
        ));
    }
    // The simulate schema advertises every analysis and its parameters.
    let simulate = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("simulate"))
        .expect("simulate tool");
    let properties = simulate
        .get("inputSchema")
        .unwrap()
        .get("properties")
        .unwrap();
    let analyses: Vec<&str> = properties
        .get("analysis")
        .unwrap()
        .get("enum")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        analyses,
        [
            "op", "dc", "tran", "pss", "pss-auto", "hb", "pac", "pxf", "pnoise", "ac", "noise"
        ]
    );
    for parameter in [
        "name",
        "netlist",
        "parameters",
        "timeStep",
        "period",
        "harmonics",
        "stopTime",
        "startFrequency",
        "stopFrequency",
        "points",
        "outputNode",
        "inputSource",
        "solver",
        "adaptive",
        "temperatureCelsius",
    ] {
        assert!(
            matches!(properties.get(parameter), Some(JsonValue::Object(_))),
            "simulate schema is missing '{parameter}'"
        );
    }
    // The parameters property is an object whose values are strings.
    let parameters = properties.get("parameters").expect("parameters property");
    assert_eq!(
        parameters.get("type").and_then(JsonValue::as_str),
        Some("object")
    );
    assert_eq!(
        parameters
            .get("additionalProperties")
            .and_then(|value| value.get("type"))
            .and_then(JsonValue::as_str),
        Some("string")
    );
    // temperatureCelsius is an optional number (degrees Celsius converted
    // to kelvin for the spice hook; absent = engine nominal behaviour).
    let temperature = properties
        .get("temperatureCelsius")
        .expect("temperatureCelsius property");
    assert_eq!(
        temperature.get("type").and_then(JsonValue::as_str),
        Some("number")
    );
    let temperature_description = temperature
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("temperatureCelsius description");
    assert!(
        temperature_description.contains("Celsius"),
        "{temperature_description}"
    );
    assert!(
        temperature_description.contains("kelvin"),
        "{temperature_description}"
    );
    // The simulate annotations are unchanged by the new optional argument.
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
fn simulate_accepts_an_accuracy_mode_and_reports_it() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(
                50,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"accuracy\":\"liberal\"}",
            ),
            tool_call(51, "simulate", "{\"name\":\"divider\",\"analysis\":\"op\"}"),
            tool_call(
                52,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"accuracy\":\"fast\"}",
            ),
            tool_call(
                53,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"dc\",\"source\":\"V_V1\",\
\"start\":0,\"stop\":2,\"step\":1,\"accuracy\":\"conservative\"}",
            ),
        ],
    );
    let liberal = structured(&responses[0]);
    let block = liberal.get("accuracy").expect("accuracy block");
    assert_eq!(
        block.get("mode").and_then(JsonValue::as_str),
        Some("liberal")
    );
    assert_eq!(
        block.get("maxIterations").and_then(JsonValue::as_i64),
        Some(50)
    );
    assert_eq!(liberal.get("converged"), Some(&JsonValue::Bool(true)));
    assert!(liberal.get("iterations").unwrap().as_i64().unwrap() > 0);

    // The default is moderate.
    let moderate = structured(&responses[1]);
    assert_eq!(
        moderate
            .get("accuracy")
            .and_then(|block| block.get("mode"))
            .and_then(JsonValue::as_str),
        Some("moderate")
    );

    // Unknown modes are rejected as malformed parameters.
    assert_eq!(error_code(&responses[2]), -32602);
    assert!(error_message(&responses[2]).contains("fast"));

    // DC summaries carry the block too.
    let conservative = structured(&responses[3]);
    assert_eq!(
        conservative
            .get("accuracy")
            .and_then(|block| block.get("mode"))
            .and_then(JsonValue::as_str),
        Some("conservative")
    );
    assert_eq!(
        conservative.get("points").and_then(JsonValue::as_i64),
        Some(3)
    );
}

#[test]
fn simulate_sparse_solver_and_adaptive_tran() {
    let root = inverter_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                70,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"op\",\"solver\":\"sparse\"}",
            ),
            tool_call(
                71,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"op\"}",
            ),
            tool_call(
                72,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"op\",\"solver\":\"iterative\"}",
            ),
            tool_call(
                73,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"op\",\"adaptive\":true}",
            ),
            tool_call(
                74,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"tran\",\"stopTime\":1e-9,\
                 \"timeStep\":1e-11,\"adaptive\":true}",
            ),
            tool_call(
                75,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"tran\",\"stopTime\":1e-9,\
                 \"timeStep\":1e-11,\"solver\":\"sparse\",\"adaptive\":true}",
            ),
        ],
    );
    // Sparse op: solver reported, node voltages present, run id differs
    // from the dense default.
    let sparse = structured(&responses[0]);
    assert_eq!(
        sparse.get("solver").and_then(JsonValue::as_str),
        Some("sparse")
    );
    assert_eq!(node_voltage(sparse, "vdd"), 1.8);
    assert_eq!(node_voltage(sparse, "in"), 0.9);
    let sparse_lu = structured(&responses[1]);
    assert_eq!(
        sparse_lu.get("solver").and_then(JsonValue::as_str),
        Some("sparse-lu")
    );
    assert_ne!(
        sparse.get("runId").and_then(JsonValue::as_str),
        sparse_lu.get("runId").and_then(JsonValue::as_str)
    );
    for node in ["vdd", "in", "out"] {
        let difference = (node_voltage(sparse, node) - node_voltage(sparse_lu, node)).abs();
        // Six-significant-digit JSON: rounding unit bound (the full-precision
        // 1e-9 equivalence is asserted in icstudio-spice/manifest tests).
        assert!(difference <= 2e-6, "node {node}: {difference}");
    }
    // Bad solver value and adaptive-on-op are malformed requests.
    assert_eq!(error_code(&responses[2]), -32602);
    assert!(
        error_message(&responses[2]).contains("iterative"),
        "{}",
        error_message(&responses[2])
    );
    assert_eq!(error_code(&responses[3]), -32602);
    assert!(
        error_message(&responses[3]).contains("adaptive is only supported for tran"),
        "{}",
        error_message(&responses[3])
    );
    // Adaptive tran: bounded counters present, final `out` near the steady
    // operating point the constant-input inverter sits at.
    let adaptive = structured(&responses[4]);
    assert_eq!(
        adaptive.get("solver").and_then(JsonValue::as_str),
        Some("sparse-lu")
    );
    let counters = adaptive.get("adaptive").expect("adaptive counters");
    assert!(
        counters
            .get("accepted")
            .and_then(JsonValue::as_i64)
            .unwrap()
            > 0
    );
    assert!(
        counters
            .get("rejected")
            .and_then(JsonValue::as_i64)
            .is_some()
    );
    let min_step = counters.get("minStep").and_then(JsonValue::as_f64).unwrap();
    let max_step = counters.get("maxStep").and_then(JsonValue::as_f64).unwrap();
    assert!(min_step > 0.0 && min_step <= max_step);
    assert!(adaptive.get("points").and_then(JsonValue::as_i64).unwrap() > 1);
    // Sparse+adaptive is its own configuration (and run id).
    let sparse_adaptive = structured(&responses[5]);
    assert_eq!(
        sparse_adaptive.get("solver").and_then(JsonValue::as_str),
        Some("sparse")
    );
    assert!(sparse_adaptive.get("adaptive").is_some());
    assert_ne!(
        sparse_adaptive.get("runId").and_then(JsonValue::as_str),
        adaptive.get("runId").and_then(JsonValue::as_str)
    );

    // Without an active project a well-formed sparse call is -32003.
    let orphan = McpServer::new(root.clone(), None);
    let responses = serve(
        &orphan,
        &[tool_call(
            76,
            "simulate",
            "{\"name\":\"inverter\",\"analysis\":\"op\",\"solver\":\"sparse\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

fn resources_list(id: u64) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"resources/list\",\"params\":{{}}}}")
}

fn resource_read(id: u64, uri: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"resources/read\",\"params\":{{\"uri\":\"{uri}\"}}}}"
    )
}

/// Text of the first content entry of a successful resource read.
fn resource_text(response: &JsonValue) -> String {
    response
        .get("result")
        .expect("successful resource read")
        .get("contents")
        .expect("contents")
        .as_array()
        .expect("contents array")[0]
        .get("text")
        .and_then(JsonValue::as_str)
        .expect("text body")
        .to_string()
}

fn persisted_run(summary: &JsonValue) -> String {
    summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id")
        .to_string()
}

#[test]
fn simulate_persist_writes_a_manifest() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Without persist nothing is written and no run id is reported.
    let responses = serve(
        &server,
        &[tool_call(
            30,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\"}",
        )],
    );
    assert!(structured(&responses[0]).get("persistedRun").is_none());
    assert!(!root.join(".icstudio/results").exists());

    let arguments = "{\"name\":\"divider\",\"analysis\":\"op\",\"persist\":true}";
    let responses = serve(&server, &[tool_call(31, "simulate", arguments)]);
    let run = persisted_run(structured(&responses[0]));
    assert!(run.starts_with("divider-op-"), "{run}");
    assert_eq!(run.len(), "divider-op-".len() + 8, "{run}");

    let directory = root.join(".icstudio/results").join(&run);
    let stored = ResultStore::open(&directory).expect("persisted manifest");
    let manifest = stored.manifest();
    assert_eq!(manifest.run_id, run);
    assert_eq!(manifest.analysis, "op");
    assert_eq!(manifest.solver, "icstudio-reference");
    assert_eq!(manifest.solver_version, "0.1.0");
    assert_eq!(manifest.input_hash, run[run.len() - 8..]);
    let snapshot = icstudio_project::ProjectStore::open(&root)
        .expect("open project")
        .project()
        .snapshot();
    assert_eq!(manifest.project_id, snapshot.project_id.to_hex());
    assert_eq!(manifest.project_revision, snapshot.revision.0);
    // Divider nodes `in` and `out` become one-sample signals (ground is not stored).
    let names: Vec<&str> = stored.signals().keys().map(String::as_str).collect();
    assert_eq!(names, ["in", "out"]);
    assert!(stored.signals()["in"].axis == [0.0]);

    // The run id is deterministic for the same netlist and analysis.
    let responses = serve(&server, &[tool_call(32, "simulate", arguments)]);
    assert_eq!(persisted_run(structured(&responses[0])), run);
    assert_eq!(
        ResultStore::list(&root.join(".icstudio/results")).unwrap(),
        [run]
    );
}

#[test]
fn simulate_parameters_override_changes_op_without_touching_stored_schematic() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let schematic_file = root.join(".icstudio/schematics/divider.icsch");
    let bytes_before = std::fs::read(&schematic_file).expect("stored schematic bytes");
    let stored_before = SchematicStore::open(&root, "divider").unwrap();

    // Default run: a 1k/1k divider halves the 1 V input.
    let responses = serve(
        &server,
        &[tool_call(
            90,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\"}",
        )],
    );
    let default = structured(&responses[0]);
    assert_eq!(node_voltage(default, "out"), 0.5);
    let default_run = default
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("default run id")
        .to_string();

    // Overriding `rval` to 2k moves the output to one third of the input
    // and gives the run its own identity.
    let responses = serve(
        &server,
        &[tool_call(
            91,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":{\"rval\":\"2k\"}}",
        )],
    );
    let overridden = structured(&responses[0]);
    let output = node_voltage(overridden, "out");
    assert!((output - 1.0 / 3.0).abs() < 1e-6, "output {output}");
    let overridden_run = overridden
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("overridden run id");
    assert!(
        overridden_run.starts_with("divider-op-"),
        "{overridden_run}"
    );
    assert_ne!(overridden_run, default_run);

    // The tool's explicit accuracy is honoured on the overridden path
    // (unlike the CLI, which uses moderate): the summary reports liberal
    // and the run identity differs from the moderate overridden run.
    let responses = serve(
        &server,
        &[tool_call(
            92,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\",\"accuracy\":\"liberal\",\
             \"parameters\":{\"rval\":\"2k\"}}",
        )],
    );
    let liberal = structured(&responses[0]);
    assert_eq!(
        liberal
            .get("accuracy")
            .and_then(|block| block.get("mode"))
            .and_then(JsonValue::as_str),
        Some("liberal")
    );
    assert_ne!(
        liberal.get("runId").and_then(JsonValue::as_str),
        Some(overridden_run)
    );

    // Overriding with the declared value, and an empty parameters object,
    // both reproduce the default run exactly.
    for (id, arguments) in [
        (
            93,
            "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":{\"rval\":\"1k\"}}",
        ),
        (
            94,
            "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":{}}",
        ),
    ] {
        let responses = serve(&server, &[tool_call(id, "simulate", arguments)]);
        let summary = structured(&responses[0]);
        assert_eq!(node_voltage(summary, "out"), 0.5);
        assert_eq!(
            summary.get("runId").and_then(JsonValue::as_str),
            Some(default_run.as_str())
        );
    }

    // The stored schematic is untouched: same bytes, revision, and
    // declared parameter values.
    let bytes_after = std::fs::read(&schematic_file).expect("stored schematic bytes");
    assert_eq!(bytes_after, bytes_before);
    let stored_after = SchematicStore::open(&root, "divider").unwrap();
    assert_eq!(stored_after.revision(), stored_before.revision());
    assert_eq!(
        stored_after.parameters().get("rval").map(String::as_str),
        Some("1k")
    );
    assert_eq!(
        stored_after.parameters().get("r2val").map(String::as_str),
        Some("1k")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn simulate_parameters_persist_stores_run_without_touching_stored_schematic() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let schematic_file = root.join(".icstudio/schematics/divider.icsch");
    let bytes_before = std::fs::read(&schematic_file).expect("stored schematic bytes");

    let responses = serve(
        &server,
        &[tool_call(
            95,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\",\"persist\":true,\
             \"parameters\":{\"rval\":\"2k\"}}",
        )],
    );
    let summary = structured(&responses[0]);
    let output = node_voltage(summary, "out");
    assert!((output - 1.0 / 3.0).abs() < 1e-6, "output {output}");
    let run = persisted_run(summary);
    assert!(run.starts_with("divider-op-"), "{run}");
    assert_eq!(
        summary.get("runId").and_then(JsonValue::as_str),
        Some(run.as_str())
    );
    let directory = root.join(".icstudio/results").join(&run);
    assert!(directory.join("manifest.icres").is_file());

    // Persisting the overridden run wrote only derived results: the
    // stored schematic is byte-identical at the same revision.
    assert_eq!(
        std::fs::read(&schematic_file).expect("stored schematic bytes"),
        bytes_before
    );
    assert_eq!(
        SchematicStore::open(&root, "divider").unwrap().revision(),
        1
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn simulate_parameters_reject_netlist_and_non_string_values() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Parameters apply to stored schematics only, never to
            // netlist runs.
            tool_call(
                96,
                "simulate",
                "{\"netlist\":\"whatever.spice\",\"analysis\":\"op\",\
                 \"parameters\":{\"rval\":\"2k\"}}",
            ),
            // Values must be strings.
            tool_call(
                97,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":{\"rval\":2}}",
            ),
            // The argument itself must be an object.
            tool_call(
                98,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":\"rval=2k\"}",
            ),
            tool_call(
                99,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":[\"rval=2k\"]}",
            ),
            // An invalid parameter name is rejected by name.
            tool_call(
                100,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\
                 \"parameters\":{\"my param\":\"1k\"}}",
            ),
        ],
    );
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    assert!(
        error_message(&responses[0]).contains("parameters"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[0]).contains("netlist"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[1]).contains("parameters"),
        "{}",
        error_message(&responses[1])
    );
    assert!(
        error_message(&responses[4]).contains("my param"),
        "{}",
        error_message(&responses[4])
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn simulate_parameters_and_temperature_combine_on_the_overridden_path() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let run_id = |summary: &JsonValue| {
        summary
            .get("runId")
            .and_then(JsonValue::as_str)
            .expect("run id")
            .to_string()
    };

    // Legacy default run (no temperature): 0.5 V out.
    let responses = serve(
        &server,
        &[tool_call(
            101,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\"}",
        )],
    );
    let default = structured(&responses[0]).clone();
    assert_eq!(node_voltage(&default, "out"), 0.5);
    let default_run = run_id(&default);

    // Parameters-only run: one third out, its own identity.
    let responses = serve(
        &server,
        &[tool_call(
            102,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":{\"rval\":\"2k\"}}",
        )],
    );
    let overridden = structured(&responses[0]).clone();
    let overridden_out = node_voltage(&overridden, "out");
    assert!(
        (overridden_out - 1.0 / 3.0).abs() < 1e-6,
        "output {overridden_out}"
    );
    let overridden_run = run_id(&overridden);
    assert_ne!(overridden_run, default_run);

    // Parameters + temperature: the override still applies (resistors are
    // temperature-independent in the engine) and the temperature folds
    // into the run identity on the overridden path, so the run id differs
    // from both the default and the parameters-only run.
    let responses = serve(
        &server,
        &[tool_call(
            103,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\",\"parameters\":{\"rval\":\"2k\"},\
             \"temperatureCelsius\":125}",
        )],
    );
    let combined = structured(&responses[0]).clone();
    let combined_out = node_voltage(&combined, "out");
    assert!(
        (combined_out - 1.0 / 3.0).abs() < 1e-6,
        "output {combined_out}"
    );
    let combined_run = run_id(&combined);
    assert!(combined_run.starts_with("divider-op-"), "{combined_run}");
    assert_ne!(combined_run, overridden_run);
    assert_ne!(combined_run, default_run);
    // No new summary fields: the shape is exactly the legacy one.
    assert!(combined.get("temperatureCelsius").is_none(), "{combined:?}");
    assert!(combined.get("temperatureK").is_none(), "{combined:?}");

    // Temperature alone (schematic branch): the divider voltage is
    // unchanged, but the run identity still folds the temperature in.
    let responses = serve(
        &server,
        &[tool_call(
            104,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"op\",\"temperatureCelsius\":125}",
        )],
    );
    let tempered = structured(&responses[0]).clone();
    assert_eq!(node_voltage(&tempered, "out"), 0.5);
    assert_ne!(run_id(&tempered), default_run);

    // The stored schematic is untouched by all of the above.
    assert_eq!(
        SchematicStore::open(&root, "divider").unwrap().revision(),
        1
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn simulate_rejects_bad_temperature_celsius_before_the_active_project_check() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Below absolute zero after conversion (-26.85 K).
            tool_call(
                105,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"temperatureCelsius\":-300}",
            ),
            // Exactly absolute zero converts to 0 K, which is not > 0.
            tool_call(
                106,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"temperatureCelsius\":-273.15}",
            ),
            // Wrong type.
            tool_call(
                107,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"temperatureCelsius\":\"hot\"}",
            ),
            // Parses to a non-finite number.
            tool_call(
                108,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"temperatureCelsius\":1e999}",
            ),
            // Present but null is not absent.
            tool_call(
                109,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"temperatureCelsius\":null}",
            ),
        ],
    );
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
        assert!(
            error_message(response).contains("temperatureCelsius"),
            "response {index}: {}",
            error_message(response)
        );
    }
    assert!(
        error_message(&responses[0]).contains("-300"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[3]).contains("inf"),
        "{}",
        error_message(&responses[3])
    );

    // Precedence: a bad temperature is -32602 even with no active project
    // configured (it is checked before the -32003 neighbour), while a
    // valid temperature still reaches the -32003 check.
    let unconfigured = McpServer::new(root.clone(), None);
    let responses = serve(
        &unconfigured,
        &[
            tool_call(
                110,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"temperatureCelsius\":-300}",
            ),
            tool_call(
                111,
                "simulate",
                "{\"name\":\"divider\",\"analysis\":\"op\",\"temperatureCelsius\":25}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(error_message(&responses[0]).contains("temperatureCelsius"));
    assert_eq!(error_code(&responses[1]), -32003);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn result_resources_round_trip() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            33,
            "simulate",
            "{\"name\":\"divider\",\"analysis\":\"dc\",\"source\":\"V_V1\",\
\"start\":0,\"stop\":2,\"step\":1,\"persist\":true}",
        )],
    );
    let run = persisted_run(structured(&responses[0]));

    let result_uri = format!("icstudio://result/{run}");
    let responses = serve(
        &server,
        &[
            resources_list(34),
            resource_read(35, "icstudio://results"),
            resource_read(36, &result_uri),
        ],
    );

    // resources/list appends the M2 entries after the recorded M1 ones.
    let resources = responses[0]
        .get("result")
        .unwrap()
        .get("resources")
        .unwrap()
        .as_array()
        .unwrap();
    let uris: Vec<&str> = resources
        .iter()
        .filter_map(|resource| resource.get("uri"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(uris[0], "icstudio://status");
    assert!(uris.contains(&"icstudio://results"));
    assert!(uris.contains(&result_uri.as_str()));

    // The index lists the persisted run id.
    let index = parse(&resource_text(&responses[1])).unwrap();
    assert_eq!(
        index.get("runIds").unwrap().as_array().unwrap()[0].as_str(),
        Some(run.as_str())
    );

    // The bounded read carries the manifest, counts, and per-signal statistics.
    let body = parse(&resource_text(&responses[2])).unwrap();
    let manifest = body.get("manifest").unwrap();
    assert_eq!(manifest.get("runId").unwrap().as_str(), Some(run.as_str()));
    assert_eq!(manifest.get("analysis").unwrap().as_str(), Some("dc"));
    assert_eq!(
        manifest.get("solver").unwrap().as_str(),
        Some("icstudio-reference")
    );
    assert_eq!(body.get("signalCount").unwrap().as_i64(), Some(2));
    assert_eq!(body.get("truncated").unwrap(), &JsonValue::Bool(false));
    let signals = body.get("signals").unwrap().as_array().unwrap();
    assert_eq!(signals.len(), 2);
    let output = signals
        .iter()
        .find(|signal| signal.get("name").unwrap().as_str() == Some("out"))
        .expect("out signal");
    assert_eq!(output.get("unit").unwrap().as_str(), Some("V"));
    assert_eq!(output.get("samples").unwrap().as_i64(), Some(3));
    assert_eq!(output.get("min").unwrap().as_f64(), Some(0.0));
    // The shunt conductance makes the maximum infinitesimally below 1 V.
    assert!((output.get("max").unwrap().as_f64().unwrap() - 1.0).abs() < 1e-6);
    assert_eq!(output.get("first").unwrap().as_f64(), Some(0.0));
    assert!((output.get("last").unwrap().as_f64().unwrap() - 1.0).abs() < 1e-6);
    assert_eq!(output.get("preview").unwrap().as_array().unwrap().len(), 3);
}

#[test]
fn bounded_result_read_caps_signals_and_preview_points() {
    let root = divider_project();
    let run = "big-dc-00000000";
    let manifest = RunManifest {
        run_id: run.to_string(),
        project_id: "0123456789abcdef0123456789abcdef".to_string(),
        project_revision: 1,
        analysis: "dc".to_string(),
        input_hash: "00000000".to_string(),
        solver: "icstudio-reference".to_string(),
        solver_version: "0.1.0".to_string(),
    };
    let signals: Vec<Signal> = (0..20)
        .map(|index| Signal {
            name: format!("n{index:02}"),
            unit: "V".to_string(),
            axis: (0..300).map(|point| point as f64).collect(),
            values: (0..300)
                .map(|point| point as f64 * (index as f64 + 1.0))
                .collect(),
        })
        .collect();
    ResultStore::save(
        &root.join(".icstudio/results").join(run),
        &ResultSet::new(manifest, signals).unwrap(),
    )
    .unwrap();

    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[resource_read(37, &format!("icstudio://result/{run}"))],
    );
    let body = parse(&resource_text(&responses[0])).unwrap();
    assert_eq!(body.get("signalCount").unwrap().as_i64(), Some(20));
    assert_eq!(body.get("truncated").unwrap(), &JsonValue::Bool(true));
    let signals = body.get("signals").unwrap().as_array().unwrap();
    assert_eq!(signals.len(), 16);
    for signal in signals {
        let preview = signal.get("preview").unwrap().as_array().unwrap();
        assert_eq!(preview.len(), 256);
        // First and last samples are always included.
        assert_eq!(preview[0].as_array().unwrap()[0].as_f64(), Some(0.0));
        assert_eq!(preview[255].as_array().unwrap()[0].as_f64(), Some(299.0));
    }
}

#[test]
fn unknown_result_run_is_an_unknown_resource() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            resource_read(38, "icstudio://result/nope-op-00000000"),
            // A run id is one path component: traversal is unknown, not opened.
            resource_read(39, "icstudio://result/../../escape"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32002);
    assert_eq!(error_code(&responses[1]), -32002);
}

#[test]
fn result_resources_require_an_active_project() {
    let root = unique_temp();
    let server = McpServer::new(root, None);
    let responses = serve(
        &server,
        &[
            resources_list(40),
            resource_read(41, "icstudio://results"),
            resource_read(42, "icstudio://result/any-op-00000000"),
        ],
    );
    // The recorded resources still list; no result entries are appended.
    let uris: Vec<&str> = responses[0]
        .get("result")
        .unwrap()
        .get("resources")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|resource| resource.get("uri"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(uris, ["icstudio://status"]);
    assert_eq!(error_code(&responses[1]), -32003);
    assert_eq!(error_code(&responses[2]), -32003);
}

/// A stored inverter with a load capacitor: VDD/VIN sources and a
/// PMOS/NMOS pair driving `out`.
fn inverter_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "inverter-demo",
        icstudio_project::ObjectId::new(0x1234_5678_9abc_def0, 0x0fed_cba9_8765_4321),
    )
    .unwrap();
    let inverter = Schematic::new("inverter")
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
        .with_instance(
            Instance::primitive("CL", DeviceKind::Capacitor, nets(&["out", "0"]), "1p").unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &inverter).unwrap();
    root
}

#[test]
fn simulate_tran_ac_and_noise_return_bounded_sweep_summaries() {
    let root = inverter_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                60,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"tran\",\"stopTime\":1e-9,\"timeStep\":1e-11,\"adaptive\":false}",
            ),
            tool_call(
                61,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"ac\",\"startFrequency\":1e3,\
\"stopFrequency\":1e9,\"points\":5}",
            ),
            tool_call(
                62,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"noise\",\"startFrequency\":1e3,\
\"stopFrequency\":1e9,\"points\":5,\"outputNode\":\"out\",\"inputSource\":\"V_VIN\"}",
            ),
        ],
    );
    for (response, analysis) in responses.iter().zip(["tran", "ac", "noise"]) {
        let summary = structured(response);
        assert_eq!(
            summary.get("analysis").and_then(JsonValue::as_str),
            Some(analysis)
        );
        assert!(
            summary
                .get("runId")
                .and_then(JsonValue::as_str)
                .unwrap()
                .starts_with(&format!("inverter-{analysis}-"))
        );
        assert_eq!(summary.get("converged"), Some(&JsonValue::Bool(true)));
        let signals = summary.get("signals").unwrap().as_array().unwrap();
        assert!(!signals.is_empty());
        for signal in signals {
            for member in ["min", "max", "first", "last"] {
                assert!(signal.get(member).and_then(JsonValue::as_f64).is_some());
            }
            assert!(signal.get("preview").unwrap().as_array().unwrap().len() <= 16);
        }
        assert!(summary.get("sampled").unwrap().as_i64().unwrap() <= 16);
    }
    let tran = structured(&responses[0]);
    assert_eq!(tran.get("points").and_then(JsonValue::as_i64), Some(101));
    let noise = structured(&responses[2]);
    assert_eq!(
        noise.get("outputNode").and_then(JsonValue::as_str),
        Some("out")
    );
    assert_eq!(
        noise.get("inputSource").and_then(JsonValue::as_str),
        Some("V_VIN")
    );
    assert!(noise.get("integratedOutputVariance").is_some());
}

#[test]
fn simulate_bounds_transient_samples_and_signals() {
    // A 72-node resistor chain: the summary keeps at most 16 signals with at
    // most 16 preview points each.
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
    let responses = serve(
        &server,
        &[tool_call(
            63,
            "simulate",
            "{\"name\":\"chain\",\"analysis\":\"tran\",\"stopTime\":4e-10,\"timeStep\":1e-11,\"adaptive\":false}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("points").and_then(JsonValue::as_i64), Some(41));
    assert_eq!(summary.get("sampled").and_then(JsonValue::as_i64), Some(16));
    assert_eq!(summary.get("truncated"), Some(&JsonValue::Bool(true)));
    let signals = summary.get("signals").unwrap().as_array().unwrap();
    assert_eq!(signals.len(), 16);
    for signal in signals {
        assert_eq!(signal.get("samples").and_then(JsonValue::as_i64), Some(41));
        assert_eq!(signal.get("preview").unwrap().as_array().unwrap().len(), 16);
    }
}

#[test]
fn simulate_rejects_bad_analysis_and_parameters() {
    let root = inverter_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(
                64,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"bogus\"}",
            ),
            tool_call(
                65,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"tran\"}",
            ),
            tool_call(
                66,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"ac\",\"startFrequency\":1e3,\
\"stopFrequency\":1e9,\"points\":0}",
            ),
            tool_call(
                67,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"noise\",\"startFrequency\":1e3,\
\"stopFrequency\":1e9,\"points\":5,\"outputNode\":\"missing\"}",
            ),
        ],
    );
    // Unknown analysis and missing parameters are malformed requests.
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(error_message(&responses[0]).contains("bogus"));
    assert_eq!(error_code(&responses[1]), -32602);
    assert!(error_message(&responses[1]).contains("timeStep"));
    // Solver-level rejects are execution failures.
    assert_eq!(error_code(&responses[2]), -32001);
    assert_eq!(error_code(&responses[3]), -32001);
    assert!(error_message(&responses[3]).contains("missing"));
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

#[test]
fn schematic_create_persists_an_empty_schematic_at_revision_1_and_inspect_agrees() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(20, "schematic.create", "{\"name\":\"fresh\"}"),
            tool_call(21, "schematic.inspect", "{\"name\":\"fresh\"}"),
        ],
    );
    let created = structured(&responses[0]);
    assert_eq!(created.get("name").unwrap().as_str(), Some("fresh"));
    assert_eq!(created.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(created.get("ports").unwrap().as_array().unwrap().len(), 0);
    assert_eq!(
        created.get("instances").unwrap().as_array().unwrap().len(),
        0
    );
    assert_eq!(
        created.get("parameters").unwrap(),
        &JsonValue::Object(Default::default())
    );
    // The create summary is exactly the inspect summary of the stored schematic.
    assert_eq!(structured(&responses[0]), structured(&responses[1]));

    let stored = SchematicStore::open(&root, "fresh").unwrap();
    assert_eq!(stored.name(), "fresh");
    assert_eq!(stored.revision(), 1);
    assert!(stored.ports().is_empty());
    assert!(stored.instances().is_empty());
    assert!(stored.parameters().is_empty());
}

#[test]
fn duplicate_schematic_create_is_a_named_error_and_leaves_the_stored_schematic_unchanged() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let before = SchematicStore::open(&root, "divider").unwrap();
    let responses = serve(
        &server,
        &[tool_call(22, "schematic.create", "{\"name\":\"divider\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("schematic 'divider' already exists"),
        "{}",
        error_message(&responses[0])
    );
    let after = SchematicStore::open(&root, "divider").unwrap();
    assert_eq!(after.name(), before.name());
    assert_eq!(after.revision(), before.revision());
    assert_eq!(after.ports(), before.ports());
    assert_eq!(
        after.instances().keys().collect::<Vec<_>>(),
        before.instances().keys().collect::<Vec<_>>()
    );
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["divider".to_string()]
    );
}

#[test]
fn bad_schematic_create_parameters_are_invalid_params_and_never_write() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Missing name.
            tool_call(23, "schematic.create", "{}"),
            // Name must be a string.
            tool_call(24, "schematic.create", "{\"name\":42}"),
        ],
    );
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    // None of the rejected creates reached the store.
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["divider".to_string()]
    );
}

#[test]
fn invalid_schematic_create_is_a_named_execution_error_and_never_writes() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(25, "schematic.create", "{\"name\":\"\"}"),
            // The CLI passes --name verbatim to Schematic::new without
            // trimming, so a whitespace-padded name is invalid, not trimmed.
            tool_call(26, "schematic.create", "{\"name\":\" fresh \"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("invalid schematic ''"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(
        error_message(&responses[1]).contains("invalid schematic ' fresh '"),
        "{}",
        error_message(&responses[1])
    );
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["divider".to_string()]
    );
}

#[test]
fn schematic_create_requires_an_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(27, "schematic.create", "{\"name\":\"fresh\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

#[test]
fn schematic_import_cdl_two_subckts_inspect_agrees_and_store_reopens_at_revision_1() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    std::fs::write(
        root.join("import.cdl"),
        "* imported inverter\n\
         *.SUBCKT inv in out vdd vss\n\
         *.PARAM w=1u l=0.15u\n\
         M1 out in vdd vdd pmos w=2u l=0.15u\n\
         R1 out vss 1k\n\
         *.ENDS inv\n\
         *.SUBCKT top a y vdd vss\n\
         X1 a y vdd vss inv\n\
         R2 y vss 2k\n\
         *.ENDS top\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                30,
                "schematic.import",
                "{\"path\":\"import.cdl\",\"format\":\"cdl\"}",
            ),
            tool_call(31, "schematic.inspect", "{\"name\":\"inv\"}"),
            tool_call(32, "schematic.inspect", "{\"name\":\"top\"}"),
        ],
    );
    let imported = structured(&responses[0]);
    let entries = imported.get("schematics").unwrap().as_array().unwrap();
    let names: Vec<Option<&str>> = entries
        .iter()
        .map(|entry| entry.get("name").and_then(|value| value.as_str()))
        .collect();
    assert_eq!(names, [Some("inv"), Some("top")]);
    assert!(
        entries
            .iter()
            .all(|entry| entry.get("revision").and_then(|value| value.as_i64()) == Some(1))
    );
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["divider".to_string(), "inv".to_string(), "top".to_string()]
    );

    let instance_master = |summary: &JsonValue, name: &str| -> Option<(String, String)> {
        let instances = summary.get("instances")?.as_array()?;
        let instance = instances
            .iter()
            .find(|item| item.get("name").and_then(|value| value.as_str()) == Some(name))?;
        Some((
            instance.get("master")?.as_str()?.to_string(),
            instance.get("modelOrValue")?.as_str()?.to_string(),
        ))
    };
    let ports_of = |summary: &JsonValue| -> Vec<String> {
        summary
            .get("ports")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|port| port.as_str().map(str::to_string))
            .collect()
    };

    let inv_inspect = structured(&responses[1]);
    assert_eq!(inv_inspect.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(ports_of(inv_inspect), ["in", "out", "vdd", "vss"]);
    assert_eq!(
        inv_inspect
            .get("parameters")
            .unwrap()
            .get("w")
            .unwrap()
            .as_str(),
        Some("1u")
    );
    assert_eq!(
        inv_inspect
            .get("parameters")
            .unwrap()
            .get("l")
            .unwrap()
            .as_str(),
        Some("0.15u")
    );
    assert_eq!(
        instance_master(inv_inspect, "M1"),
        Some(("primitive:mosfet".to_string(), "pmos".to_string()))
    );
    assert_eq!(
        instance_master(inv_inspect, "R1"),
        Some(("primitive:resistor".to_string(), "1k".to_string()))
    );

    let top_inspect = structured(&responses[2]);
    assert_eq!(top_inspect.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(ports_of(top_inspect), ["a", "y", "vdd", "vss"]);
    assert_eq!(
        instance_master(top_inspect, "X1"),
        Some(("subckt:inv".to_string(), String::new()))
    );
    assert_eq!(
        instance_master(top_inspect, "R2"),
        Some(("primitive:resistor".to_string(), "2k".to_string()))
    );

    // The store reopens both imported schematics at revision 1 with the
    // same structure `schematic.inspect` reported.
    let inv = SchematicStore::open(&root, "inv").unwrap();
    assert_eq!(inv.revision(), 1);
    assert_eq!(inv.ports(), ["in", "out", "vdd", "vss"]);
    assert_eq!(inv.parameters().get("w").unwrap(), "1u");
    assert_eq!(inv.parameters().get("l").unwrap(), "0.15u");
    assert!(inv.positions().is_empty());
    assert!(inv.wires().is_empty());
    assert!(inv.labels().is_empty());
    let m1 = inv.instances().get("M1").unwrap();
    assert_eq!(m1.master().text(), "primitive:mosfet");
    assert_eq!(m1.terminals(), ["out", "in", "vdd", "vdd"]);
    assert_eq!(m1.model_or_value(), "pmos");
    assert_eq!(m1.parameters().get("w").unwrap(), "2u");
    assert_eq!(m1.parameters().get("l").unwrap(), "0.15u");

    let top = SchematicStore::open(&root, "top").unwrap();
    assert_eq!(top.revision(), 1);
    assert_eq!(top.ports(), ["a", "y", "vdd", "vss"]);
    let x1 = top.instances().get("X1").unwrap();
    assert_eq!(x1.master().text(), "subckt:inv");
    assert_eq!(x1.master().name(), "inv");
    assert_eq!(x1.terminals(), ["a", "y", "vdd", "vss"]);
    assert_eq!(x1.model_or_value(), "");
}

#[test]
fn schematic_import_spectre_inspects_and_reopens_at_revision_1() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    std::fs::write(
        root.join("import.spectre"),
        "simulator lang=spectre insensitive=yes\n\
         subckt inv (in out vdd vss)\n\
         parameters w=1u l=0.15u\n\
         M1 (out in vdd vdd) pmos w=2u l=0.15u\n\
         R1 (out vss) resistor r=1k\n\
         ends inv\n\
         subckt top (a y vdd vss)\n\
         X1 (a y vdd vss) inv\n\
         ends top\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                35,
                "schematic.import",
                "{\"path\":\"import.spectre\",\"format\":\"spectre\"}",
            ),
            tool_call(36, "schematic.inspect", "{\"name\":\"inv\"}"),
            tool_call(37, "schematic.inspect", "{\"name\":\"top\"}"),
        ],
    );
    let imported = structured(&responses[0]);
    let entries = imported.get("schematics").unwrap().as_array().unwrap();
    let names: Vec<Option<&str>> = entries
        .iter()
        .map(|entry| entry.get("name").and_then(|value| value.as_str()))
        .collect();
    assert_eq!(names, [Some("inv"), Some("top")]);
    assert!(
        entries
            .iter()
            .all(|entry| entry.get("revision").and_then(|value| value.as_i64()) == Some(1))
    );

    let inv_inspect = structured(&responses[1]);
    let inv_ports: Vec<&str> = inv_inspect
        .get("ports")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(inv_ports, ["in", "out", "vdd", "vss"]);
    assert_eq!(
        inv_inspect
            .get("parameters")
            .unwrap()
            .get("w")
            .unwrap()
            .as_str(),
        Some("1u")
    );
    let top_inspect = structured(&responses[2]);
    let top_instances = top_inspect.get("instances").unwrap().as_array().unwrap();
    let x1 = top_instances
        .iter()
        .find(|item| item.get("name").and_then(|value| value.as_str()) == Some("X1"))
        .expect("X1 in inspect summary");
    assert_eq!(x1.get("master").unwrap().as_str(), Some("subckt:inv"));
    assert_eq!(x1.get("modelOrValue").unwrap().as_str(), Some(""));

    let inv = SchematicStore::open(&root, "inv").unwrap();
    assert_eq!(inv.revision(), 1);
    assert_eq!(inv.ports(), ["in", "out", "vdd", "vss"]);
    assert!(inv.positions().is_empty());
    let m1 = inv.instances().get("M1").unwrap();
    assert_eq!(m1.master().text(), "primitive:mosfet");
    assert_eq!(m1.terminals(), ["out", "in", "vdd", "vdd"]);
    assert_eq!(m1.model_or_value(), "pmos");
    let r1 = inv.instances().get("R1").unwrap();
    assert_eq!(r1.master().text(), "primitive:resistor");
    assert_eq!(r1.model_or_value(), "resistor");
    assert_eq!(r1.parameters().get("r").unwrap(), "1k");

    let top = SchematicStore::open(&root, "top").unwrap();
    assert_eq!(top.revision(), 1);
    assert_eq!(top.ports(), ["a", "y", "vdd", "vss"]);
    assert_eq!(
        top.instances().get("X1").unwrap().master().text(),
        "subckt:inv"
    );
}

#[test]
fn schematic_import_duplicate_name_is_atomic_and_writes_nothing() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    SchematicStore::save(&root, 0, &Schematic::new("top").unwrap()).unwrap();
    std::fs::write(
        root.join("import.cdl"),
        "*.SUBCKT inv in out vdd vss\n\
         M1 out in vdd vdd pmos w=2u\n\
         *.ENDS inv\n\
         *.SUBCKT top a y vdd vss\n\
         X1 a y vdd vss inv\n\
         *.ENDS top\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            40,
            "schematic.import",
            "{\"path\":\"import.cdl\",\"format\":\"cdl\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("schematic 'top' already exists"),
        "{}",
        error_message(&responses[0])
    );
    // Atomicity: the clashing `top` is one of several circuits, yet nothing
    // was written -- `inv` is absent and `top` is untouched.
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["divider".to_string(), "top".to_string()]
    );
    assert!(SchematicStore::open(&root, "inv").is_err());
    let top = SchematicStore::open(&root, "top").unwrap();
    assert_eq!(top.revision(), 1);
    assert!(top.instances().is_empty());
}

#[test]
fn malformed_schematic_import_and_missing_file_are_named_errors_and_write_nothing() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    std::fs::write(
        root.join("bad.cdl"),
        "*.SUBCKT bad a b\nQ1 a b c model\n*.ENDS bad\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                41,
                "schematic.import",
                "{\"path\":\"bad.cdl\",\"format\":\"cdl\"}",
            ),
            tool_call(
                42,
                "schematic.import",
                "{\"path\":\"no-such.cdl\",\"format\":\"cdl\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("invalid cdl netlist 'bad.cdl':"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(
        error_message(&responses[1]).contains("cannot read input 'no-such.cdl':"),
        "{}",
        error_message(&responses[1])
    );
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["divider".to_string()]
    );
    assert!(SchematicStore::open(&root, "bad").is_err());
}

#[test]
fn schematic_import_rejects_unknown_format_escapes_and_bad_arguments() {
    let root = divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    std::fs::write(
        root.join("import.cdl"),
        "*.SUBCKT inv a b\nR1 a b 1k\n*.ENDS inv\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            // Unknown format.
            tool_call(
                50,
                "schematic.import",
                "{\"path\":\"import.cdl\",\"format\":\"verilog\"}",
            ),
            // Absolute and escaping paths.
            tool_call(
                51,
                "schematic.import",
                "{\"path\":\"/tmp/import.cdl\",\"format\":\"cdl\"}",
            ),
            tool_call(
                52,
                "schematic.import",
                "{\"path\":\"../import.cdl\",\"format\":\"cdl\"}",
            ),
            tool_call(
                53,
                "schematic.import",
                "{\"path\":\"netlists/../import.cdl\",\"format\":\"cdl\"}",
            ),
            tool_call(54, "schematic.import", "{\"path\":\"\",\"format\":\"cdl\"}"),
            // Missing fields.
            tool_call(55, "schematic.import", "{}"),
            tool_call(56, "schematic.import", "{\"format\":\"cdl\"}"),
            tool_call(57, "schematic.import", "{\"path\":\"import.cdl\"}"),
            // Wrong-typed fields.
            tool_call(58, "schematic.import", "{\"path\":42,\"format\":\"cdl\"}"),
            tool_call(
                59,
                "schematic.import",
                "{\"path\":\"import.cdl\",\"format\":42}",
            ),
        ],
    );
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    assert!(
        error_message(&responses[0])
            .contains("unknown schematic import format 'verilog'; expected 'cdl|spectre'"),
        "{}",
        error_message(&responses[0])
    );
    // None of the rejected calls wrote anything.
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["divider".to_string()]
    );
}

#[test]
fn schematic_import_requires_an_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(
            60,
            "schematic.import",
            "{\"path\":\"import.cdl\",\"format\":\"cdl\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}

/// A two-level hierarchy: `top` instantiates the child schematic `stage`
/// (instance `X1`) and adds its own resistor. `stage` declares the
/// parameter `rval=1k` and uses it as `R1`'s model-or-value, so flattening
/// must substitute `1k` (no parameter reference survives into the
/// exported text). Mirrors the CLI export fixture.
fn export_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "export-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    let stage = Schematic::new("stage")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive(
                "M1",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vdd", "vdd"]),
                "pmos",
            )
            .unwrap()
            .with_parameter("w", "2u")
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["out", "vss"]), "rval").unwrap(),
        )
        .unwrap();
    assert_eq!(
        SchematicStore::save(&root, 0, &stage).unwrap().revision(),
        1
    );
    let top = Schematic::new("top")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_port("y")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap()
        .with_instance(
            Instance::subcircuit("X1", "stage", nets(&["a", "y", "vdd", "vss"])).unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["y", "vss"]), "2k").unwrap(),
        )
        .unwrap();
    assert_eq!(SchematicStore::save(&root, 0, &top).unwrap().revision(), 1);
    root
}

/// `(kind, terminals, model-or-value)` of every device, in the
/// name-sorted order of the IR instance maps.
fn netlist_devices(
    netlist: &icstudio_netlist::Netlist,
) -> Vec<(icstudio_netlist::DeviceKind, Vec<String>, String)> {
    netlist
        .circuits()
        .values()
        .flat_map(|circuit| circuit.instances().values())
        .map(|instance| {
            (
                instance.kind,
                instance.terminals.clone(),
                instance.model_or_value.clone(),
            )
        })
        .collect()
}

/// The exported `text` parses back (in `format`) to exactly the flattened
/// netlist of the stored `top` schematic, and the export is flattened: one
/// circuit, no subcircuit instance of the child `stage`, and the
/// substituted parameter value (`1k`, not `rval`) is what survives.
fn assert_export_matches_flattened(root: &std::path::Path, format: &str, text: &str) {
    let top = SchematicStore::open(root, "top").unwrap();
    let library = icstudio_spice::schematic_library(root).unwrap();
    let flattened = icstudio_schematic::netlist(&top, &library).unwrap();
    let parsed = if format == "cdl" {
        icstudio_netlist::cdl::parse(text).expect("parse exported CDL")
    } else {
        icstudio_netlist::spectre::parse(text).expect("parse exported Spectre")
    };
    assert_eq!(parsed.top(), flattened.top(), "{format}");
    assert_eq!(parsed.circuits().len(), 1, "{format}");
    assert!(!parsed.circuits().contains_key("stage"), "{format}");
    assert_eq!(
        netlist_devices(&parsed),
        netlist_devices(&flattened),
        "{format}"
    );
    assert!(!text.contains("stage"), "{format}: {text}");
    assert!(
        !text
            .lines()
            .any(|line| line.starts_with("X1 ") || line.starts_with("X1 (")),
        "{format}: {text}"
    );
    assert!(!text.contains("rval"), "{format}: {text}");
    assert!(text.contains("1k"), "{format}: {text}");
    assert!(
        parsed
            .circuits()
            .values()
            .flat_map(|circuit| circuit.instances().values())
            .all(|instance| instance.kind != icstudio_netlist::DeviceKind::Subcircuit),
        "{format}"
    );
}

#[test]
fn schematic_export_cdl_parses_back_to_the_flattened_netlist_and_truncates() {
    let root = export_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // A nested output exercises parent-directory creation, and the
    // pre-existing longer sentinel exercises the truncate/replace policy.
    let relativepath = "exports/nested/top.cdl";
    let destination = root.join(relativepath);
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(&destination, vec![b'x'; 10_000]).unwrap();
    let arguments = format!("{{\"name\":\"top\",\"format\":\"cdl\",\"path\":\"{relativepath}\"}}");
    let responses = serve(
        &server,
        &[
            tool_call(70, "schematic.export", &arguments),
            "{\"jsonrpc\":\"2.0\",\"id\":71,\"method\":\"tools/list\",\"params\":{}}".to_string(),
        ],
    );
    // Documented shape: {name, format, path, bytes, top, devices} and
    // nothing else (in particular, `path`, not the CLI's `output`).
    let summary = structured(&responses[0]).clone();
    assert_eq!(summary.get("name").unwrap().as_str(), Some("top"));
    assert_eq!(summary.get("format").unwrap().as_str(), Some("cdl"));
    assert_eq!(summary.get("path").unwrap().as_str(), Some(relativepath));
    assert!(summary.get("output").is_none(), "{summary:?}");
    assert_eq!(summary.get("top").unwrap().as_str(), Some("top"));
    // Two devices from `stage` (M1, R1) plus `top`'s own R2.
    assert_eq!(summary.get("devices").unwrap().as_i64(), Some(3));

    let text = std::fs::read_to_string(&destination).expect("read exported CDL");
    assert_eq!(
        summary.get("bytes").unwrap().as_i64(),
        Some(text.len() as i64),
        "junk must have been truncated away"
    );
    assert_export_matches_flattened(&root, "cdl", &text);

    // The tool advertises honest write hints: it writes a file (not
    // read-only, not destructive), and re-exporting replaces (not
    // idempotent-annotated).
    let tools = responses[1]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let export_tool = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("schematic.export"))
        .expect("schematic.export tool");
    let annotations = export_tool.get("annotations").expect("annotations");
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("destructiveHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("idempotentHint"),
        Some(&JsonValue::Bool(false))
    );

    // Exporting did not modify the stored schematics.
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["stage".to_string(), "top".to_string()]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn schematic_export_spectre_parses_back_to_the_flattened_netlist() {
    let root = export_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let relativepath = "exports/top.spectre";
    let destination = root.join(relativepath);
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(&destination, "sentinel-to-be-replaced").unwrap();
    let arguments =
        format!("{{\"name\":\"top\",\"format\":\"spectre\",\"path\":\"{relativepath}\"}}");
    let responses = serve(&server, &[tool_call(72, "schematic.export", &arguments)]);
    let summary = structured(&responses[0]).clone();
    assert_eq!(summary.get("name").unwrap().as_str(), Some("top"));
    assert_eq!(summary.get("format").unwrap().as_str(), Some("spectre"));
    assert_eq!(summary.get("path").unwrap().as_str(), Some(relativepath));
    assert!(summary.get("output").is_none(), "{summary:?}");
    assert_eq!(summary.get("top").unwrap().as_str(), Some("top"));
    assert_eq!(summary.get("devices").unwrap().as_i64(), Some(3));

    let text = std::fs::read_to_string(&destination).expect("read exported Spectre");
    assert_ne!(text, "sentinel-to-be-replaced");
    assert_eq!(
        summary.get("bytes").unwrap().as_i64(),
        Some(text.len() as i64)
    );
    assert_export_matches_flattened(&root, "spectre", &text);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn schematic_export_unknown_schematic_format_escapes_and_bad_arguments_write_nothing() {
    let root = export_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let escape = root.parent().unwrap().join("escape-export.cdl");
    let _ = std::fs::remove_file(&escape);
    let responses = serve(
        &server,
        &[
            // Unknown schematic: named -32001 listing what exists.
            tool_call(
                80,
                "schematic.export",
                "{\"name\":\"missing\",\"format\":\"cdl\",\"path\":\"missing.cdl\"}",
            ),
            // Unknown format.
            tool_call(
                81,
                "schematic.export",
                "{\"name\":\"top\",\"format\":\"verilog\",\"path\":\"top.v\"}",
            ),
            // Absolute and escaping paths.
            tool_call(
                82,
                "schematic.export",
                "{\"name\":\"top\",\"format\":\"cdl\",\"path\":\"/tmp/top.cdl\"}",
            ),
            tool_call(
                83,
                "schematic.export",
                "{\"name\":\"top\",\"format\":\"cdl\",\"path\":\"../escape-export.cdl\"}",
            ),
            tool_call(
                84,
                "schematic.export",
                "{\"name\":\"top\",\"format\":\"cdl\",\"path\":\"exports/../top.cdl\"}",
            ),
            tool_call(
                85,
                "schematic.export",
                "{\"name\":\"top\",\"format\":\"cdl\",\"path\":\"\"}",
            ),
            // Missing fields.
            tool_call(86, "schematic.export", "{}"),
            tool_call(
                87,
                "schematic.export",
                "{\"format\":\"cdl\",\"path\":\"top.cdl\"}",
            ),
            tool_call(
                88,
                "schematic.export",
                "{\"name\":\"top\",\"path\":\"top.cdl\"}",
            ),
            tool_call(
                89,
                "schematic.export",
                "{\"name\":\"top\",\"format\":\"cdl\"}",
            ),
            // Wrong-typed fields.
            tool_call(
                90,
                "schematic.export",
                "{\"name\":42,\"format\":\"cdl\",\"path\":\"top.cdl\"}",
            ),
            tool_call(
                91,
                "schematic.export",
                "{\"name\":\"top\",\"format\":42,\"path\":\"top.cdl\"}",
            ),
            tool_call(
                92,
                "schematic.export",
                "{\"name\":\"top\",\"format\":\"cdl\",\"path\":42}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001, "response 0");
    assert!(
        error_message(&responses[0]).contains("unknown schematic 'missing'"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[0]).contains("stage")
            && error_message(&responses[0]).contains("top"),
        "{}",
        error_message(&responses[0])
    );
    for (index, response) in responses.iter().enumerate().skip(1) {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    assert!(
        error_message(&responses[1])
            .contains("unknown schematic export format 'verilog'; expected 'cdl|spectre'"),
        "{}",
        error_message(&responses[1])
    );
    // None of the rejected calls wrote anything.
    assert!(!root.join("missing.cdl").exists());
    assert!(!root.join("top.v").exists());
    assert!(!root.join("top.cdl").exists());
    assert!(!escape.exists(), "no file may escape the active project");
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["stage".to_string(), "top".to_string()]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn schematic_export_requires_an_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(
            93,
            "schematic.export",
            "{\"name\":\"top\",\"format\":\"cdl\",\"path\":\"top.cdl\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}
