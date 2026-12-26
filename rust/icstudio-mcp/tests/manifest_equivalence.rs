//! Equivalence proof for the shared run manifest: the CLI, the MCP gateway,
//! and the SDK-facing function in `icstudio-spice` (the one the workbench
//! calls) produce the same run id and byte-identical summary JSON for the same
//! project, schematic, analysis, and package.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, escape, parse};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, Rect};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_spice::SimulationRequest;

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-manifest-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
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

/// The stored divider at revision 1 inside a project with a real snapshot.
fn divider_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "manifest-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

/// Runs the CLI and returns trimmed stdout.
fn run_cli(arguments: &[String]) -> String {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = icstudio_cli::run(arguments, &mut out, &mut err);
    assert_eq!(status, 0, "cli stderr: {}", String::from_utf8_lossy(&err));
    String::from_utf8(out).unwrap().trim_end().to_string()
}

/// Runs one MCP `simulate` call and returns the exact summary text.
fn run_mcp(root: &std::path::Path, arguments: &str) -> String {
    let response = mcp_response(root, arguments);
    response
        .get("result")
        .unwrap_or_else(|| panic!("successful MCP result: {response:?}"))
        .get("content")
        .expect("content")
        .as_array()
        .expect("content array")[0]
        .get("text")
        .and_then(JsonValue::as_str)
        .expect("summary text")
        .to_string()
}

/// Runs one MCP `simulate` call and returns its JSON-RPC error message.
fn run_mcp_error(root: &std::path::Path, arguments: &str) -> String {
    let response = mcp_response(root, arguments);
    response
        .get("error")
        .unwrap_or_else(|| panic!("MCP error response: {response:?}"))
        .get("message")
        .and_then(JsonValue::as_str)
        .expect("error message")
        .to_string()
}

fn mcp_response(root: &std::path::Path, arguments: &str) -> JsonValue {
    let server = McpServer::new(root.to_path_buf(), Some(root.to_path_buf()));
    let request = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\
\"params\":{{\"name\":\"simulate\",\"arguments\":{arguments}}}}}"
    );
    let mut output = Vec::new();
    server
        .serve(
            &mut Cursor::new(format!("{request}\n").into_bytes()),
            &mut output,
        )
        .unwrap();
    parse(String::from_utf8(output).unwrap().lines().next().unwrap()).unwrap()
}

/// Runs one MCP tool call and returns the full JSON-RPC response.
fn mcp_tool_response(root: &std::path::Path, tool: &str, arguments: &str) -> JsonValue {
    let server = McpServer::new(root.to_path_buf(), Some(root.to_path_buf()));
    let request = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\
         \"params\":{{\"name\":\"{tool}\",\"arguments\":{arguments}}}}}"
    );
    let mut output = Vec::new();
    server
        .serve(
            &mut Cursor::new(format!("{request}\n").into_bytes()),
            &mut output,
        )
        .unwrap();
    parse(String::from_utf8(output).unwrap().lines().next().unwrap()).unwrap()
}

/// The `structuredContent` of a successful MCP tool response.
fn structured_of(response: &JsonValue) -> &JsonValue {
    response
        .get("result")
        .unwrap_or_else(|| panic!("successful MCP result: {response:?}"))
        .get("structuredContent")
        .expect("structured content")
}

/// Runs one MCP `simulate` call and returns its `(code, message)` error.
fn mcp_error(root: &std::path::Path, arguments: &str) -> (i64, String) {
    let response = mcp_tool_response(root, "simulate", arguments);
    let error = response
        .get("error")
        .unwrap_or_else(|| panic!("MCP error response: {response:?}"));
    (
        error.get("code").and_then(JsonValue::as_i64).expect("code"),
        error
            .get("message")
            .and_then(JsonValue::as_str)
            .expect("message")
            .to_string(),
    )
}

/// First linearly interpolated falling crossing of `threshold`.
fn falling_crossing(axis: &[f64], values: &[f64], threshold: f64) -> f64 {
    assert_eq!(axis.len(), values.len());
    for pair in axis.windows(2).zip(values.windows(2)) {
        let (times, voltages) = (pair.0, pair.1);
        if voltages[0] > threshold && voltages[1] <= threshold {
            let fraction = (voltages[0] - threshold) / (voltages[0] - voltages[1]);
            return times[0] + fraction * (times[1] - times[0]);
        }
    }
    panic!("no falling crossing of {threshold} in {values:?}");
}

/// Runs the CLI and returns `(exit status, stderr)`.
fn run_cli_error(arguments: &[String]) -> (i32, String) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = icstudio_cli::run(arguments, &mut out, &mut err);
    assert!(out.is_empty(), "failing CLI writes no stdout");
    (status, String::from_utf8(err).unwrap())
}

#[test]
fn cli_mcp_and_sdk_share_one_op_run_manifest() {
    let root = divider_project();
    let path = root.to_string_lossy().to_string();

    // The SDK-facing function the workbench calls.
    let direct = icstudio_spice::run_simulation(&root, &SimulationRequest::op("divider"))
        .expect("direct op run");

    // The CLI prints exactly the shared summary JSON.
    let cli = run_cli(&[
        "simulate".to_string(),
        "--path".to_string(),
        path.clone(),
        "--schematic".to_string(),
        "divider".to_string(),
        "--analysis".to_string(),
        "op".to_string(),
    ]);

    // The MCP tool returns the same text as its content and structured content.
    let mcp = run_mcp(&root, "{\"name\":\"divider\",\"analysis\":\"op\"}");

    assert_eq!(cli, direct.to_json(), "CLI summary");
    assert_eq!(mcp, direct.to_json(), "MCP summary");
    let parsed = parse(&mcp).expect("summary is JSON");
    assert_eq!(
        parsed.get("runId").and_then(JsonValue::as_str),
        Some(direct.run_id())
    );
    assert_eq!(
        parsed.get("analysis").and_then(JsonValue::as_str),
        Some("op")
    );

    // The persisted manifest names the same identity and provenance.
    let persisted =
        icstudio_spice::run_simulation(&root, &SimulationRequest::op("divider").with_persist(true))
            .expect("persisted op run");
    assert_eq!(persisted.run_id(), direct.run_id());
    let stored = icstudio_results::ResultStore::open(
        &icstudio_spice::results_root(&root).join(direct.run_id()),
    )
    .expect("persisted manifest");
    let manifest = stored.manifest();
    assert_eq!(manifest.run_id, direct.run_id());
    assert_eq!(manifest.analysis, "op");
    assert_eq!(manifest.solver, icstudio_spice::SOLVER);
    assert_eq!(manifest.solver_version, icstudio_spice::SOLVER_VERSION);
    assert_eq!(
        manifest.input_hash,
        &direct.run_id()[direct.run_id().len() - 8..]
    );
    let snapshot = icstudio_project::ProjectStore::open(&root)
        .expect("open project")
        .project()
        .snapshot();
    assert_eq!(manifest.project_id, snapshot.project_id.to_hex());
    assert_eq!(manifest.project_revision, snapshot.revision.0);

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cli_mcp_and_sdk_share_one_dc_run_manifest() {
    let root = divider_project();
    let path = root.to_string_lossy().to_string();

    let direct = icstudio_spice::run_simulation(
        &root,
        &SimulationRequest::dc("divider", "V_V1", 0.0, 2.0, 1.0)
            .with_model_package("open_demo_level1"),
    )
    .expect("direct dc run");

    let cli = run_cli(&[
        "simulate".to_string(),
        "--path".to_string(),
        path.clone(),
        "--schematic".to_string(),
        "divider".to_string(),
        "--analysis".to_string(),
        "dc".to_string(),
        "--source".to_string(),
        "V_V1".to_string(),
        "--start".to_string(),
        "0".to_string(),
        "--stop".to_string(),
        "2".to_string(),
        "--step".to_string(),
        "1".to_string(),
        "--package".to_string(),
        "open_demo_level1".to_string(),
    ]);

    let mcp = run_mcp(
        &root,
        "{\"name\":\"divider\",\"analysis\":\"dc\",\"source\":\"V_V1\",\
\"start\":0,\"stop\":2,\"step\":1,\"modelPackage\":\"open_demo_level1\"}",
    );

    assert_eq!(cli, direct.to_json(), "CLI summary");
    assert_eq!(mcp, direct.to_json(), "MCP summary");
    let parsed = parse(&mcp).expect("summary is JSON");
    assert_eq!(
        parsed.get("runId").and_then(JsonValue::as_str),
        Some(direct.run_id())
    );
    assert_eq!(parsed.get("points").and_then(JsonValue::as_i64), Some(3));

    let _ = std::fs::remove_dir_all(root);
}

/// A stored inverter with a load capacitor: VDD/VIN sources and a
/// PMOS/NMOS pair driving `out`.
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
        .with_instance(
            Instance::primitive("CL", DeviceKind::Capacitor, nets(&["out", "0"]), "1p").unwrap(),
        )
        .unwrap()
}

/// The stored inverter inside a project with a real snapshot.
fn inverter_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "manifest-inverter",
        icstudio_project::ObjectId::new(0x1234_5678_9abc_def0, 0x0fed_cba9_8765_4321),
    )
    .unwrap();
    SchematicStore::save(&root, 0, &inverter()).unwrap();
    root
}

#[test]
fn cli_mcp_and_sdk_share_one_tran_run_manifest() {
    let root = inverter_project();
    let path = root.to_string_lossy().to_string();
    let direct =
        icstudio_spice::run_simulation(&root, &SimulationRequest::tran("inverter", 1e-11, 1e-9))
            .expect("direct tran run");
    let cli = run_cli(&[
        "simulate".to_string(),
        "--path".to_string(),
        path,
        "--schematic".to_string(),
        "inverter".to_string(),
        "--analysis".to_string(),
        "tran".to_string(),
        "--stop-time".to_string(),
        "1e-9".to_string(),
        "--time-step".to_string(),
        "1e-11".to_string(),
    ]);
    let mcp = run_mcp(
        &root,
        "{\"name\":\"inverter\",\"analysis\":\"tran\",\"stopTime\":1e-9,\"timeStep\":1e-11}",
    );
    assert_eq!(cli, direct.to_json(), "CLI summary");
    assert_eq!(mcp, direct.to_json(), "MCP summary");
    let parsed = parse(&mcp).expect("summary is JSON");
    assert_eq!(
        parsed.get("runId").and_then(JsonValue::as_str),
        Some(direct.run_id())
    );
    assert_eq!(
        parsed.get("analysis").and_then(JsonValue::as_str),
        Some("tran")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cli_mcp_and_sdk_share_one_ac_run_manifest() {
    let root = inverter_project();
    let path = root.to_string_lossy().to_string();
    let direct =
        icstudio_spice::run_simulation(&root, &SimulationRequest::ac("inverter", 1e3, 1e9, 5))
            .expect("direct ac run");
    let cli = run_cli(&[
        "simulate".to_string(),
        "--path".to_string(),
        path,
        "--schematic".to_string(),
        "inverter".to_string(),
        "--analysis".to_string(),
        "ac".to_string(),
        "--start-frequency".to_string(),
        "1e3".to_string(),
        "--stop-frequency".to_string(),
        "1e9".to_string(),
        "--points".to_string(),
        "5".to_string(),
    ]);
    let mcp = run_mcp(
        &root,
        "{\"name\":\"inverter\",\"analysis\":\"ac\",\"startFrequency\":1e3,\
\"stopFrequency\":1e9,\"points\":5}",
    );
    assert_eq!(cli, direct.to_json(), "CLI summary");
    assert_eq!(mcp, direct.to_json(), "MCP summary");
    let parsed = parse(&mcp).expect("summary is JSON");
    assert_eq!(
        parsed.get("runId").and_then(JsonValue::as_str),
        Some(direct.run_id())
    );
    assert_eq!(
        parsed.get("analysis").and_then(JsonValue::as_str),
        Some("ac")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cli_mcp_and_sdk_share_one_noise_run_manifest() {
    let root = inverter_project();
    let path = root.to_string_lossy().to_string();
    // Defaults: the first non-ground node and the first independent source.
    let direct =
        icstudio_spice::run_simulation(&root, &SimulationRequest::noise("inverter", 1e3, 1e9, 5))
            .expect("direct noise run");
    let cli = run_cli(&[
        "simulate".to_string(),
        "--path".to_string(),
        path.clone(),
        "--schematic".to_string(),
        "inverter".to_string(),
        "--analysis".to_string(),
        "noise".to_string(),
        "--start-frequency".to_string(),
        "1e3".to_string(),
        "--stop-frequency".to_string(),
        "1e9".to_string(),
        "--points".to_string(),
        "5".to_string(),
    ]);
    let mcp = run_mcp(
        &root,
        "{\"name\":\"inverter\",\"analysis\":\"noise\",\"startFrequency\":1e3,\
\"stopFrequency\":1e9,\"points\":5}",
    );
    assert_eq!(cli, direct.to_json(), "CLI summary");
    assert_eq!(mcp, direct.to_json(), "MCP summary");
    let parsed = parse(&mcp).expect("summary is JSON");
    assert_eq!(
        parsed.get("runId").and_then(JsonValue::as_str),
        Some(direct.run_id())
    );
    assert_eq!(
        parsed.get("analysis").and_then(JsonValue::as_str),
        Some("noise")
    );

    // An explicit output node and input source are the same run as their
    // resolved defaults when they name the defaults themselves.
    let output = parsed
        .get("outputNode")
        .and_then(JsonValue::as_str)
        .unwrap();
    let input = parsed
        .get("inputSource")
        .and_then(JsonValue::as_str)
        .unwrap();
    let explicit = icstudio_spice::run_simulation(
        &root,
        &SimulationRequest::new(
            "inverter",
            icstudio_spice::Analysis::Noise {
                start_frequency: 1e3,
                stop_frequency: 1e9,
                points: 5,
                output_node: Some(output.to_string()),
                input_source: Some(input.to_string()),
            },
        ),
    )
    .expect("explicit noise run");
    assert_eq!(explicit.run_id(), direct.run_id());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn cli_and_mcp_report_the_same_unknown_schematic_and_package_messages() {
    let root = divider_project();
    let path = root.to_string_lossy().to_string();

    // Unknown schematic: the MCP -32001 message is the CLI message body.
    let mcp = run_mcp_error(&root, "{\"name\":\"missing\",\"analysis\":\"op\"}");
    let (status, stderr) = run_cli_error(&[
        "simulate".to_string(),
        "--path".to_string(),
        path.clone(),
        "--schematic".to_string(),
        "missing".to_string(),
        "--analysis".to_string(),
        "op".to_string(),
    ]);
    assert_eq!(status, 1);
    assert_eq!(stderr, format!("icstudio: {mcp}\n"));
    assert!(mcp.starts_with("cannot read schematic 'missing':"), "{mcp}");

    // Unknown model package: the MCP -32602 message is the CLI message body.
    let mcp = run_mcp_error(
        &root,
        "{\"name\":\"divider\",\"analysis\":\"op\",\"modelPackage\":\"acme\"}",
    );
    let (status, stderr) = run_cli_error(&[
        "simulate".to_string(),
        "--path".to_string(),
        path,
        "--schematic".to_string(),
        "divider".to_string(),
        "--analysis".to_string(),
        "op".to_string(),
        "--package".to_string(),
        "acme".to_string(),
    ]);
    assert_eq!(status, 1);
    assert_eq!(stderr, format!("icstudio: {mcp}\n"));
    assert_eq!(
        mcp,
        "unknown model package 'acme'; expected 'open_demo_level1' or 'open_demo_bsim4'"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// An inverter whose input is a pulse (delay 1 ns, 0.1 ns edges), with weak
/// transistors (W/L of 0.15-0.3), a 5k ohm resistive load to ground, and no
/// explicit load capacitor: the capacitive load in the post-layout run comes
/// from the extracted parasitics alone, and at these drive strengths the
/// extracted ground capacitance, not the input ramp, sets the output delay.
/// The resistive load keeps the output node in the transistors' triode
/// region during the transition, where the delay is well posed.
fn pulsed_inverter() -> Schematic {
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
            Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "pulse:0,1.8,1n,0.1n,0.1n,20n,40n")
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
            .unwrap()
            .with_parameter("w", "0.3u")
            .unwrap()
            .with_parameter("l", "1u")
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
            .unwrap()
            .with_parameter("w", "0.15u")
            .unwrap()
            .with_parameter("l", "1u")
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("RL", DeviceKind::Resistor, nets(&["out", "0"]), "5k").unwrap(),
        )
        .unwrap()
}

/// Issue #20 end to end: inverter layout -> PEX (MCP `pex.run`, persisted) ->
/// back-annotated netlist file -> transient simulation of that file through
/// both the CLI (`--netlist`) and the MCP `simulate` tool (`netlist`). The
/// post-layout falling edge must cross the half-supply threshold later than
/// the ideal schematic's, and the CLI and MCP runs must agree exactly.
#[test]
fn post_layout_tran_from_pex_netlist_is_slower_and_cli_mcp_agree() {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "post-layout-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    SchematicStore::save(&root, 0, &pulsed_inverter()).unwrap();

    // One 1000 um x 1 um M1 wire labelled `out`: at 1 ohm/square and
    // 2 fF/um^2 the deck extracts 1000 ohm of series resistance and
    // 2000 fF of ground capacitance on the inverter output net.
    let shape = |layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64| LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    };
    let mut cells = BTreeMap::new();
    cells.insert(
        "TOP".to_string(),
        LayoutCell {
            labels: Vec::new(),
            name: "TOP".to_string(),
            shapes: vec![shape(1, 0, 0, 1000, 1), shape(5, 0, 0, 1, 1)],
            instances: Vec::new(),
        },
    );
    LayoutStore::save(
        &root,
        &Layout {
            name: "inverter".to_string(),
            dbu_in_meters: 1e-6,
            top: "TOP".to_string(),
            cells,
        },
    )
    .unwrap();

    // PEX through the MCP surface, persisted with its schematic back-annotated.
    let deck = "ICSTUDIO_PEX\t1\nconductor\tM1\t1\t0\t1\t2\nlabel\tout\t5\t0\n";
    let arguments = format!(
        "{{\"layout\":\"inverter\",\"rules\":\"{}\",\"schematic\":\"inverter\",\"persist\":true}}",
        escape(deck)
    );
    let pex = mcp_tool_response(&root, "pex.run", &arguments);
    let pex_run = structured_of(&pex)
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted PEX run")
        .to_string();
    let netlist_rel = format!(".icstudio/pex/{pex_run}/backannotated.spice");
    let netlist_text =
        std::fs::read_to_string(root.join(&netlist_rel)).expect("back-annotated SPICE");
    assert!(
        netlist_text.contains("Rpar_out out out#par"),
        "{netlist_text}"
    );
    assert!(
        netlist_text.contains("Cgnd_out out#par 0"),
        "{netlist_text}"
    );

    // Ideal transient of the stored schematic, persisted for exact traces.
    let ideal_text = run_mcp(
        &root,
        "{\"name\":\"inverter\",\"analysis\":\"tran\",\"stopTime\":16e-9,\
         \"timeStep\":1e-11,\"persist\":true}",
    );
    let ideal = parse(&ideal_text).expect("ideal summary is JSON");
    let ideal_run = ideal
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("ideal run id")
        .to_string();
    assert!(ideal_run.starts_with("inverter-tran-"), "{ideal_run}");

    // Post-layout transient of the PEX netlist file through CLI and MCP.
    let path = root.to_string_lossy().to_string();
    let cli_text = run_cli(&[
        "simulate".to_string(),
        "--path".to_string(),
        path,
        "--netlist".to_string(),
        netlist_rel.clone(),
        "--analysis".to_string(),
        "tran".to_string(),
        "--stop-time".to_string(),
        "16e-9".to_string(),
        "--time-step".to_string(),
        "1e-11".to_string(),
        "--persist".to_string(),
    ]);
    let mcp_text = run_mcp(
        &root,
        &format!(
            "{{\"netlist\":\"{netlist_rel}\",\"analysis\":\"tran\",\"stopTime\":16e-9,\
             \"timeStep\":1e-11,\"persist\":true}}"
        ),
    );
    assert_eq!(cli_text, mcp_text, "CLI and MCP netlist summaries");
    let post = parse(&mcp_text).expect("post-layout summary is JSON");
    let post_run = post
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("post-layout run id")
        .to_string();
    assert!(post_run.starts_with("inverter-tran-"), "{post_run}");
    assert_ne!(post_run, ideal_run, "parasitics change the run identity");
    assert_eq!(
        post.get("persistedRun").and_then(JsonValue::as_str),
        Some(post_run.as_str())
    );

    // Exact persisted traces: the device output node (`out` ideal,
    // `out#par` post-layout) crosses half supply later after extraction.
    let stored = |run: &str| {
        icstudio_results::ResultStore::open(&icstudio_spice::results_root(&root).join(run))
            .expect("persisted result set")
    };
    let ideal_store = stored(&ideal_run);
    let ideal_out = ideal_store
        .signals()
        .get("out")
        .expect("ideal output signal");
    let ideal_crossing = falling_crossing(&ideal_out.axis, &ideal_out.values, 0.9);

    let post_store = stored(&post_run);
    let post_out = post_store
        .signals()
        .get("out#par")
        .expect("post-layout device output signal");
    let post_crossing = falling_crossing(&post_out.axis, &post_out.values, 0.9);
    let post_port = post_store
        .signals()
        .get("out")
        .expect("post-layout port signal");
    let post_port_crossing = falling_crossing(&post_port.axis, &post_port.values, 0.9);
    assert!(
        post_crossing > ideal_crossing * 1.5,
        "post-layout delay {post_crossing} must exceed ideal {ideal_crossing} by a clear margin"
    );
    assert!(
        post_port_crossing > ideal_crossing,
        "post-layout port delay {post_port_crossing} must exceed ideal {ideal_crossing}"
    );

    // The bounded previews carry the same direction: at the first preview
    // sample at or below half supply, the post-layout output is later.
    let preview_crossing = |summary: &JsonValue, node: &str| -> f64 {
        let signals = summary
            .get("signals")
            .and_then(JsonValue::as_array)
            .expect("signals");
        let signal = signals
            .iter()
            .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some(node))
            .unwrap_or_else(|| panic!("signal '{node}' in {summary:?}"));
        for pair in signal
            .get("preview")
            .and_then(JsonValue::as_array)
            .expect("preview")
        {
            let pair = pair.as_array().expect("preview pair");
            let (time, voltage) = (pair[0].as_f64().unwrap(), pair[1].as_f64().unwrap());
            if voltage <= 0.9 {
                return time;
            }
        }
        panic!("no preview crossing for '{node}'");
    };
    let ideal_preview = preview_crossing(&ideal, "out");
    let post_preview = preview_crossing(&post, "out#par");
    assert!(
        post_preview > ideal_preview,
        "preview delay must grow: ideal {ideal_preview}, post-layout {post_preview}"
    );

    let _ = std::fs::remove_dir_all(root);
}

/// The MCP `simulate` netlist argument: a project-relative SPICE file runs
/// through the shared bound, while both/neither targets, traversal, absolute
/// paths, missing files, and malformed SPICE map to the documented codes.
#[test]
fn netlist_simulate_rejects_both_neither_traversal_and_missing() {
    let root = divider_project();
    std::fs::write(
        root.join("divider.spice"),
        "divider\n.subckt divider in out\nV_V1 in 0 1\nR_R1 in out 1k\nR_R2 out 0 1k\n\
         .ends divider\n",
    )
    .unwrap();

    // A project-relative netlist file simulates like the stored schematic.
    let text = run_mcp(&root, "{\"netlist\":\"divider.spice\",\"analysis\":\"op\"}");
    let parsed = parse(&text).expect("netlist summary is JSON");
    assert_eq!(
        parsed.get("analysis").and_then(JsonValue::as_str),
        Some("op")
    );
    assert!(
        parsed
            .get("runId")
            .and_then(JsonValue::as_str)
            .unwrap()
            .starts_with("divider-op-")
    );
    let nodes = parsed
        .get("nodeVoltages")
        .and_then(JsonValue::as_array)
        .expect("node voltages");
    let out = nodes
        .iter()
        .find(|entry| entry.get("node").and_then(JsonValue::as_str) == Some("out"))
        .and_then(|entry| entry.get("voltage"))
        .and_then(JsonValue::as_f64)
        .expect("out voltage");
    assert_eq!(out, 0.5);

    // Both targets and neither target are malformed requests.
    let (code, message) = mcp_error(
        &root,
        "{\"name\":\"divider\",\"netlist\":\"divider.spice\",\"analysis\":\"op\"}",
    );
    assert_eq!(code, -32602, "{message}");
    assert!(message.contains("not both"), "{message}");
    let (code, message) = mcp_error(&root, "{\"analysis\":\"op\"}");
    assert_eq!(code, -32602, "{message}");
    assert!(message.contains("requires either 'name'"), "{message}");

    // Traversal and absolute paths never leave the active project.
    let (code, message) = mcp_error(
        &root,
        "{\"netlist\":\"../outside.spice\",\"analysis\":\"op\"}",
    );
    assert_eq!(code, -32602, "{message}");
    assert!(message.contains("'..'"), "{message}");
    let (code, message) = mcp_error(&root, "{\"netlist\":\"/etc/passwd\",\"analysis\":\"op\"}");
    assert_eq!(code, -32602, "{message}");
    assert!(message.contains("must be relative"), "{message}");

    // Missing and malformed files are execution failures.
    let (code, message) = mcp_error(&root, "{\"netlist\":\"nope.spice\",\"analysis\":\"op\"}");
    assert_eq!(code, -32001, "{message}");
    assert!(
        message.contains("cannot read netlist 'nope.spice'"),
        "{message}"
    );
    std::fs::write(root.join("bad.spice"), "junk\n").unwrap();
    let (code, message) = mcp_error(&root, "{\"netlist\":\"bad.spice\",\"analysis\":\"op\"}");
    assert_eq!(code, -32001, "{message}");
    assert!(message.contains("invalid netlist 'bad.spice'"), "{message}");

    let _ = std::fs::remove_dir_all(root);
}

/// Sparse solver equivalence: CLI, MCP, and the SDK agree byte-for-byte on
/// the sparse operating point of the stored inverter, the sparse node
/// voltages match the dense ones at full precision (1e-9), and the sparse
/// run id differs from the dense one on every surface.
#[test]
fn cli_mcp_and_sdk_share_one_sparse_op_run_manifest() {
    let root = inverter_project();
    let path = root.to_string_lossy().to_string();

    let direct_sparse = icstudio_spice::run_simulation(
        &root,
        &SimulationRequest::op("inverter").with_solver(icstudio_spice::SolverKind::Sparse),
    )
    .expect("direct sparse op run");
    let direct_dense = icstudio_spice::run_simulation(
        &root,
        &SimulationRequest::op("inverter").with_solver(icstudio_spice::SolverKind::Dense),
    )
    .expect("direct dense op run");
    assert_ne!(direct_sparse.run_id(), direct_dense.run_id());
    assert_eq!(direct_sparse.solver(), icstudio_spice::SolverKind::Sparse);
    assert_eq!(
        direct_sparse.node_voltages().len(),
        direct_dense.node_voltages().len()
    );
    for ((dense_node, dense_voltage), (sparse_node, sparse_voltage)) in direct_dense
        .node_voltages()
        .iter()
        .zip(direct_sparse.node_voltages())
    {
        assert_eq!(dense_node, sparse_node);
        let tolerance = 1e-9 * dense_voltage.abs().max(1.0);
        assert!(
            (dense_voltage - sparse_voltage).abs() <= tolerance,
            "node {dense_node}: dense {dense_voltage}, sparse {sparse_voltage}"
        );
    }

    let cli = run_cli(&[
        "simulate".to_string(),
        "--path".to_string(),
        path,
        "--schematic".to_string(),
        "inverter".to_string(),
        "--analysis".to_string(),
        "op".to_string(),
        "--solver".to_string(),
        "sparse".to_string(),
    ]);
    let mcp = run_mcp(
        &root,
        "{\"name\":\"inverter\",\"analysis\":\"op\",\"solver\":\"sparse\"}",
    );
    assert_eq!(cli, direct_sparse.to_json(), "CLI sparse summary");
    assert_eq!(mcp, direct_sparse.to_json(), "MCP sparse summary");
    assert_eq!(cli, mcp, "CLI and MCP sparse summaries");
    let parsed = parse(&mcp).expect("sparse summary is JSON");
    assert_eq!(
        parsed.get("runId").and_then(JsonValue::as_str),
        Some(direct_sparse.run_id())
    );
    assert_eq!(
        parsed.get("solver").and_then(JsonValue::as_str),
        Some("sparse")
    );

    let _ = std::fs::remove_dir_all(root);
}

/// Adaptive transient equivalence: CLI `--adaptive`, MCP `"adaptive":true`,
/// and the SDK `with_adaptive(true)` request produce one run id and
/// byte-identical bounded summaries, distinct from the fixed-step run.
#[test]
fn cli_mcp_and_sdk_share_one_adaptive_tran_run_manifest() {
    let root = inverter_project();
    let path = root.to_string_lossy().to_string();

    let direct_adaptive =
        icstudio_spice::run_simulation(&root, &SimulationRequest::tran("inverter", 1e-11, 1e-9))
            .expect("direct adaptive tran run");
    let direct_fixed = icstudio_spice::run_simulation(
        &root,
        &SimulationRequest::tran("inverter", 1e-11, 1e-9).with_adaptive(false),
    )
    .expect("direct fixed tran run");
    assert_ne!(direct_adaptive.run_id(), direct_fixed.run_id());
    let counters = direct_adaptive.adaptive().expect("adaptive counters");
    assert!(counters.accepted > 0);
    assert!(counters.min_step <= counters.max_step);
    assert!(direct_fixed.adaptive().is_none());

    let cli = run_cli(&[
        "simulate".to_string(),
        "--path".to_string(),
        path,
        "--schematic".to_string(),
        "inverter".to_string(),
        "--analysis".to_string(),
        "tran".to_string(),
        "--stop-time".to_string(),
        "1e-9".to_string(),
        "--time-step".to_string(),
        "1e-11".to_string(),
        "--adaptive".to_string(),
    ]);
    let mcp = run_mcp(
        &root,
        "{\"name\":\"inverter\",\"analysis\":\"tran\",\"stopTime\":1e-9,\
         \"timeStep\":1e-11,\"adaptive\":true}",
    );
    assert_eq!(cli, direct_adaptive.to_json(), "CLI adaptive summary");
    assert_eq!(mcp, direct_adaptive.to_json(), "MCP adaptive summary");
    assert_eq!(cli, mcp, "CLI and MCP adaptive summaries");
    let parsed = parse(&mcp).expect("adaptive summary is JSON");
    assert_eq!(
        parsed.get("runId").and_then(JsonValue::as_str),
        Some(direct_adaptive.run_id())
    );
    assert_eq!(
        parsed.get("solver").and_then(JsonValue::as_str),
        Some("sparse-lu")
    );
    let adaptive = parsed.get("adaptive").expect("adaptive block");
    assert_eq!(
        adaptive.get("accepted").and_then(JsonValue::as_i64),
        Some(counters.accepted as i64)
    );
    assert_eq!(
        adaptive.get("rejected").and_then(JsonValue::as_i64),
        Some(counters.rejected as i64)
    );

    // Explicit opt-out: CLI `--fixed-step`, MCP `"adaptive":false`, and SDK `with_adaptive(false)`.
    let cli_fixed = run_cli(&[
        "simulate".to_string(),
        "--path".to_string(),
        root.to_string_lossy().to_string(),
        "--schematic".to_string(),
        "inverter".to_string(),
        "--analysis".to_string(),
        "tran".to_string(),
        "--stop-time".to_string(),
        "1e-9".to_string(),
        "--time-step".to_string(),
        "1e-11".to_string(),
        "--fixed-step".to_string(),
    ]);
    let mcp_fixed = run_mcp(
        &root,
        "{\"name\":\"inverter\",\"analysis\":\"tran\",\"stopTime\":1e-9,\
         \"timeStep\":1e-11,\"adaptive\":false}",
    );
    assert_eq!(cli_fixed, direct_fixed.to_json(), "CLI fixed-step summary");
    assert_eq!(mcp_fixed, direct_fixed.to_json(), "MCP fixed-step summary");

    let _ = std::fs::remove_dir_all(root);
}
