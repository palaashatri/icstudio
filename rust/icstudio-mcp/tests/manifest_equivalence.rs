//! Equivalence proof for the shared run manifest: the CLI, the MCP gateway,
//! and the SDK-facing function in `icstudio-spice` (the one the workbench
//! calls) produce the same run id and byte-identical summary JSON for the same
//! project, schematic, analysis, and package.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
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
