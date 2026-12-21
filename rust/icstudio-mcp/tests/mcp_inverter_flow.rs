//! End-to-end MCP inverter flow over one active project: initialize with the
//! locked protocol, discover the M2 tools, inspect a stored inverter, dry-run
//! and commit a semantic patch, simulate an operating point with persistence,
//! read the bounded result resource, and reject a stale commit without writing.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::MCP_PROTOCOL_VERSION;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-inverter-{}-{}",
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

fn request(id: u64, method: &str, params: &str) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"{method}\",\"params\":{params}}}")
}

fn tool_call(id: u64, name: &str, arguments: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"{name}\",\"arguments\":{arguments}}}}}"
    )
}

fn result(response: &JsonValue) -> &JsonValue {
    response
        .get("result")
        .unwrap_or_else(|| panic!("expected a successful result: {response:?}"))
}

fn structured(response: &JsonValue) -> &JsonValue {
    result(response)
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

/// Text of the first content entry of a successful resource read.
fn resource_text(response: &JsonValue) -> String {
    result(response)
        .get("contents")
        .expect("contents")
        .as_array()
        .expect("contents array")[0]
        .get("text")
        .and_then(JsonValue::as_str)
        .expect("text body")
        .to_string()
}

fn summary_field<'a>(summary: &'a JsonValue, key: &str) -> &'a JsonValue {
    summary
        .get(key)
        .unwrap_or_else(|| panic!("summary member '{key}': {summary:?}"))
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

/// The stored inverter at revision 1 inside a project created through the
/// transactional service (the same façade the CLI uses).
fn inverter_project() -> PathBuf {
    let root = unique_temp();
    icstudio_command::TransactionalProjectService::create(
        &root,
        "inverter-demo",
        icstudio_project::ObjectId::new(0x1234_5678_9abc_def0, 0x0fed_cba9_8765_4321),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &inverter()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

/// The patch applied by every commit in this transcript: one new port and one
/// widened PMOS.
const PATCH_OPERATIONS: &str = "[{\"op\":\"add_port\",\"name\":\"meter\"},\
{\"op\":\"set_instance_parameter\",\"instance\":\"MP\",\"name\":\"w\",\"value\":\"2u\"}]";

#[test]
fn inverter_flow_from_initialize_to_bounded_result_resource() {
    let root = inverter_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // 1. initialize, tools/list, inspect, and a dry-run patch.
    let initialize = request(
        1,
        "initialize",
        &format!(
            "{{\"protocolVersion\":\"{MCP_PROTOCOL_VERSION}\",\"capabilities\":{{}},\
\"clientInfo\":{{\"name\":\"inverter-flow\",\"version\":\"0.1.0\"}}}}"
        ),
    );
    let dry_run = format!(
        "{{\"name\":\"inverter\",\"expectedRevision\":1,\"dryRun\":true,\"operations\":{PATCH_OPERATIONS}}}"
    );
    let responses = serve(
        &server,
        &[
            initialize,
            request(2, "tools/list", "{}"),
            tool_call(3, "schematic.inspect", "{\"name\":\"inverter\"}"),
            tool_call(4, "schematic.patch", &dry_run),
        ],
    );

    // The locked protocol revision is echoed back.
    assert_eq!(
        result(&responses[0])
            .get("protocolVersion")
            .and_then(JsonValue::as_str),
        Some(MCP_PROTOCOL_VERSION)
    );

    // tools/list advertises the M2 surface.
    let tools = result(&responses[1])
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool.get("name"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        names,
        [
            "capability.report",
            "project.inspect",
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

    // schematic.inspect reports the stored revision, ports, and instances.
    let inspected = structured(&responses[2]);
    assert_eq!(summary_field(inspected, "name").as_str(), Some("inverter"));
    assert_eq!(summary_field(inspected, "revision").as_i64(), Some(1));
    let ports: Vec<&str> = summary_field(inspected, "ports")
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(ports, ["in", "out"]);
    let instances = summary_field(inspected, "instances").as_array().unwrap();
    assert_eq!(instances.len(), 4);
    let masters: Vec<&str> = instances
        .iter()
        .filter_map(|instance| instance.get("master"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert!(masters.contains(&"primitive:mosfet"));
    assert!(masters.contains(&"primitive:voltage_source"));

    // The dry run previews the patch and its flattened netlist.
    let preview = structured(&responses[3]);
    assert_eq!(summary_field(preview, "dryRun"), &JsonValue::Bool(true));
    assert_eq!(summary_field(preview, "revision").as_i64(), Some(1));
    assert_eq!(summary_field(preview, "nextRevision").as_i64(), Some(2));
    assert_eq!(
        summary_field(preview, "describe").as_str(),
        Some("2 operations: add_port x1, set_instance_parameter x1")
    );
    let netlist = summary_field(preview, "netlist");
    assert_eq!(
        netlist.get("top").and_then(JsonValue::as_str),
        Some("inverter")
    );
    assert_eq!(netlist.get("truncated"), Some(&JsonValue::Bool(false)));
    let circuits = netlist.get("circuits").unwrap().as_array().unwrap();
    assert_eq!(circuits.len(), 1);
    assert_eq!(
        circuits[0]
            .get("instances")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        4
    );

    // The dry run did not write: the stored revision and ports are unchanged.
    let stored = SchematicStore::open(&root, "inverter").unwrap();
    assert_eq!(stored.revision(), 1);
    assert_eq!(stored.ports(), ["in", "out"]);

    // 2. Commit the same patch against revision 1.
    let commit = format!(
        "{{\"name\":\"inverter\",\"expectedRevision\":1,\"operations\":{PATCH_OPERATIONS}}}"
    );
    let responses = serve(&server, &[tool_call(5, "schematic.patch", &commit)]);
    let committed = structured(&responses[0]);
    assert_eq!(summary_field(committed, "dryRun"), &JsonValue::Bool(false));
    assert_eq!(summary_field(committed, "revision").as_i64(), Some(2));
    let stored = SchematicStore::open(&root, "inverter").unwrap();
    assert_eq!(stored.revision(), 2);
    assert!(stored.ports().contains(&"meter".to_string()));
    assert_eq!(
        stored.instances()["MP"]
            .parameters()
            .get("w")
            .map(String::as_str),
        Some("2u")
    );

    // 3. Simulate the operating point and persist the exact result set.
    let responses = serve(
        &server,
        &[tool_call(
            6,
            "simulate",
            "{\"name\":\"inverter\",\"analysis\":\"op\",\"persist\":true}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary_field(summary, "analysis").as_str(), Some("op"));
    let nodes = summary_field(summary, "nodeVoltages").as_array().unwrap();
    assert!(!nodes.is_empty() && nodes.len() <= 64);
    let voltage = |name: &str| {
        nodes
            .iter()
            .find(|entry| entry.get("node").and_then(JsonValue::as_str) == Some(name))
            .and_then(|entry| entry.get("voltage"))
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("node '{name}' has no voltage"))
    };
    assert_eq!(voltage("vdd"), 1.8);
    assert_eq!(voltage("in"), 0.9);
    let output = voltage("out");
    assert!(output > 0.0 && output < 1.8, "output bias {output}");
    let run = summary_field(summary, "persistedRun")
        .as_str()
        .expect("persisted run id")
        .to_string();
    assert!(run.starts_with("inverter-op-"), "{run}");
    assert_eq!(run.len(), "inverter-op-".len() + 8, "{run}");

    // 4. The persisted run is listed and readable as a bounded resource; a
    // stale commit against revision 1 is rejected without writing.
    let stale = "{\"name\":\"inverter\",\"expectedRevision\":1,\
\"operations\":[{\"op\":\"add_port\",\"name\":\"stale\"}]}";
    let responses = serve(
        &server,
        &[
            request(7, "resources/list", "{}"),
            request(
                8,
                "resources/read",
                &format!("{{\"uri\":\"icstudio://result/{run}\"}}"),
            ),
            tool_call(9, "schematic.patch", stale),
        ],
    );

    let resources = result(&responses[0])
        .get("resources")
        .unwrap()
        .as_array()
        .unwrap();
    let uris: Vec<&str> = resources
        .iter()
        .filter_map(|resource| resource.get("uri"))
        .filter_map(JsonValue::as_str)
        .collect();
    let result_uri = format!("icstudio://result/{run}");
    assert!(uris.contains(&result_uri.as_str()), "{uris:?}");

    // The bounded read: manifest provenance, at most 16 signals, and at most
    // 256 preview points per signal.
    let body = parse(&resource_text(&responses[1])).unwrap();
    let manifest = body.get("manifest").expect("manifest");
    assert_eq!(
        manifest.get("runId").and_then(JsonValue::as_str),
        Some(run.as_str())
    );
    assert_eq!(
        manifest.get("analysis").and_then(JsonValue::as_str),
        Some("op")
    );
    assert_eq!(
        manifest.get("solver").and_then(JsonValue::as_str),
        Some("icstudio-reference")
    );
    assert!(body.get("signalCount").unwrap().as_i64().unwrap() <= 16);
    let signals = body.get("signals").unwrap().as_array().unwrap();
    assert!(!signals.is_empty() && signals.len() <= 16);
    for signal in signals {
        let preview = signal.get("preview").unwrap().as_array().unwrap();
        assert!(preview.len() <= 256);
    }

    assert_eq!(error_code(&responses[2]), -32004);
    let stored = SchematicStore::open(&root, "inverter").unwrap();
    assert_eq!(stored.revision(), 2);
    assert!(!stored.ports().contains(&"stale".to_string()));

    let _ = std::fs::remove_dir_all(root);
}
