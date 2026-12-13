//! MCP `simulate` with selectable compact device-model packages: the Level-1
//! and BSIM4-subset packages each run an inverter operating point and DC sweep,
//! unknown packages map to -32602, and an unsupported p-channel BSIM4 instance
//! is an explicit -32001 instead of a silent wrong-polarity simulation.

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
        "icstudio-mcp-models-{}-{}",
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
        .and_then(|error| error.get("message"))
        .and_then(JsonValue::as_str)
        .expect("string error message")
}

fn node_voltage(summary: &JsonValue, node: &str) -> f64 {
    summary
        .get("nodeVoltages")
        .expect("node voltages")
        .as_array()
        .expect("node voltage array")
        .iter()
        .find(|entry| entry.get("node").and_then(JsonValue::as_str) == Some(node))
        .and_then(|entry| entry.get("voltage"))
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("node '{node}' has no voltage"))
}

/// A CMOS inverter: VDD/VIN sources and a PMOS/NMOS pair driving `out`.
fn cmos_inverter(input: &str) -> Schematic {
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
            Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), input)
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
            .unwrap()
            .with_parameter("w", "2u")
            .unwrap()
            .with_parameter("l", "1u")
            .unwrap(),
        )
        .unwrap()
}

/// A resistor-load n-channel inverter; the BSIM4 subset is n-channel only.
fn nmos_inverter(input: &str) -> Schematic {
    Schematic::new("inverter_n")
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
            Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), input)
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("RD", DeviceKind::Resistor, nets(&["vdd", "out"]), "10k").unwrap(),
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
            .with_parameter("w", "2u")
            .unwrap()
            .with_parameter("l", "1u")
            .unwrap(),
        )
        .unwrap()
}

fn project(schematics: &[Schematic]) -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "model-demo",
        icstudio_project::ObjectId::new(0x1234_5678_9abc_def0, 0x0fed_cba9_8765_4321),
    )
    .unwrap();
    for schematic in schematics {
        SchematicStore::save(&root, 0, schematic).unwrap();
    }
    root
}

#[test]
fn level1_package_simulates_a_cmos_inverter_op_and_dc() {
    let root = project(&[cmos_inverter("0.9")]);
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"op\",\"modelPackage\":\"open_demo_level1\"}",
            ),
            tool_call(
                2,
                "simulate",
                "{\"name\":\"inverter\",\"analysis\":\"dc\",\"source\":\"V_VIN\",\
                 \"start\":0,\"stop\":1.8,\"step\":0.1}",
            ),
        ],
    );
    let op = structured(&responses[0]);
    assert_eq!(op.get("analysis").and_then(JsonValue::as_str), Some("op"));
    assert_eq!(node_voltage(op, "vdd"), 1.8);
    assert_eq!(node_voltage(op, "in"), 0.9);
    let output = node_voltage(op, "out");
    assert!(output > 0.0 && output < 1.8, "output bias {output}");

    let dc = structured(&responses[1]);
    assert_eq!(dc.get("analysis").and_then(JsonValue::as_str), Some("dc"));
    assert_eq!(dc.get("points").and_then(JsonValue::as_i64), Some(19));
    let swept = dc.get("output").unwrap();
    assert_eq!(swept.get("min").and_then(JsonValue::as_f64), Some(0.0));
    assert_eq!(swept.get("max").and_then(JsonValue::as_f64), Some(1.8));
    assert_eq!(swept.get("final").and_then(JsonValue::as_f64), Some(1.8));
}

#[test]
fn bsim4_package_simulates_an_nmos_inverter_op_and_dc() {
    let low_root = project(&[nmos_inverter("0")]);
    let low_server = McpServer::new(low_root.clone(), Some(low_root));
    let low = serve(
        &low_server,
        &[tool_call(
            3,
            "simulate",
            "{\"name\":\"inverter_n\",\"analysis\":\"op\",\"modelPackage\":\"open_demo_bsim4\"}",
        )],
    );
    let low_voltage = node_voltage(structured(&low[0]), "out");
    assert!(
        low_voltage > 1.5,
        "input low must hold the output high: {low_voltage}"
    );

    let high_root = project(&[nmos_inverter("1.8")]);
    let high_server = McpServer::new(high_root.clone(), Some(high_root));
    let high = serve(
        &high_server,
        &[tool_call(
            4,
            "simulate",
            "{\"name\":\"inverter_n\",\"analysis\":\"op\",\"modelPackage\":\"open_demo_bsim4\"}",
        )],
    );
    let high_voltage = node_voltage(structured(&high[0]), "out");
    assert!(
        high_voltage < 0.3,
        "input high must pull the output low: {high_voltage}"
    );

    let sweep = serve(
        &low_server,
        &[tool_call(
            5,
            "simulate",
            "{\"name\":\"inverter_n\",\"analysis\":\"dc\",\"source\":\"V_VIN\",\
             \"start\":0,\"stop\":1.8,\"step\":0.1,\"modelPackage\":\"open_demo_bsim4\"}",
        )],
    );
    let summary = structured(&sweep[0]);
    assert_eq!(summary.get("points").and_then(JsonValue::as_i64), Some(19));
}

#[test]
fn bsim4_package_accepts_a_pmos_instance_via_polarity_mirror() {
    // The demo BSIM4 package now carries a mirrored `pmos` card
    // (BSIM4 PMOS polarity mirror slice): the CMOS inverter OP
    // simulates successfully instead of the former named refusal.
    let root = project(&[cmos_inverter("0.9")]);
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            6,
            "simulate",
            "{\"name\":\"inverter\",\"analysis\":\"op\",\"modelPackage\":\"open_demo_bsim4\"}",
        )],
    );
    let summary = structured(&responses[0]).clone();
    let out = node_voltage(&summary, "out");
    assert!(out.is_finite(), "pmos inverter OP out={out}");
    let run = summary
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("run id")
        .to_string();
    assert!(run.starts_with("inverter-op-"), "{run}");
}

#[test]
fn bsim4_schematic_temperature_moves_the_output_in_the_model_predicted_direction() {
    // At a mid bias (VIN = 0.6 V, low overdrive) the demo BSIM4 card's
    // KT1 = -1e-3 V/K lowers Vth by 0.098 V at 125 C (98 K above nominal),
    // which dominates the UTE = -1.5 mobility factor (~0.65x) at this
    // overdrive: the NMOS conducts more, the 10k load drop grows, and the
    // output falls. (At VIN = 1.8 V the two factors would nearly cancel,
    // which is why this fixture biases mid-range.)
    let root = project(&[nmos_inverter("0.6")]);
    let server = McpServer::new(root.clone(), Some(root));
    let nominal = serve(
        &server,
        &[tool_call(
            8,
            "simulate",
            "{\"name\":\"inverter_n\",\"analysis\":\"op\",\"modelPackage\":\"open_demo_bsim4\"}",
        )],
    );
    let nominal = structured(&nominal[0]).clone();
    let nominal_out = node_voltage(&nominal, "out");
    let nominal_run = nominal
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("nominal run id")
        .to_string();
    assert!(nominal_run.starts_with("inverter_n-op-"), "{nominal_run}");
    // The summary shape is unchanged: no temperature field is surfaced.
    assert!(nominal.get("temperatureCelsius").is_none(), "{nominal:?}");
    assert!(nominal.get("temperatureK").is_none(), "{nominal:?}");

    let hot = serve(
        &server,
        &[tool_call(
            9,
            "simulate",
            "{\"name\":\"inverter_n\",\"analysis\":\"op\",\"modelPackage\":\"open_demo_bsim4\",\
             \"temperatureCelsius\":125}",
        )],
    );
    let hot = structured(&hot[0]);
    let hot_out = node_voltage(hot, "out");
    assert!(
        hot_out < nominal_out,
        "125 C must pull the output down (Vth drop dominates): hot {hot_out} vs nominal {nominal_out}"
    );
    let hot_run = hot
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("hot run id");
    assert!(hot_run.starts_with("inverter_n-op-"), "{hot_run}");
    assert_ne!(
        hot_run, nominal_run,
        "a present temperature folds into the run id"
    );
    assert!(hot.get("temperatureCelsius").is_none(), "{hot:?}");
    assert!(hot.get("temperatureK").is_none(), "{hot:?}");

    // Absent reproduces the legacy nominal run exactly (id and value).
    let again = serve(
        &server,
        &[tool_call(
            10,
            "simulate",
            "{\"name\":\"inverter_n\",\"analysis\":\"op\",\"modelPackage\":\"open_demo_bsim4\"}",
        )],
    );
    let again = structured(&again[0]);
    assert_eq!(node_voltage(again, "out"), nominal_out);
    assert_eq!(
        again.get("runId").and_then(JsonValue::as_str),
        Some(nominal_run.as_str())
    );
}

#[test]
fn bsim4_netlist_temperature_runs_and_folds_into_the_run_id() {
    let root = project(&[nmos_inverter("0.6")]);
    std::fs::write(
        root.join("inverter_n.spice"),
        "inverter_n\n\
         .subckt inverter_n in out vdd\n\
         V_VDD vdd 0 1.8\n\
         V_VIN in 0 0.6\n\
         R_RD vdd out 10k\n\
         M_MN out in 0 0 nmos w=2u l=1u\n\
         .ends inverter_n\n",
    )
    .unwrap();
    let server = McpServer::new(root.clone(), Some(root));
    let nominal = serve(
        &server,
        &[tool_call(
            11,
            "simulate",
            "{\"netlist\":\"inverter_n.spice\",\"analysis\":\"op\",\
             \"modelPackage\":\"open_demo_bsim4\"}",
        )],
    );
    let nominal = structured(&nominal[0]).clone();
    let nominal_out = node_voltage(&nominal, "out");
    let nominal_run = nominal
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("nominal run id")
        .to_string();

    let hot = serve(
        &server,
        &[tool_call(
            12,
            "simulate",
            "{\"netlist\":\"inverter_n.spice\",\"analysis\":\"op\",\
             \"modelPackage\":\"open_demo_bsim4\",\"temperatureCelsius\":125}",
        )],
    );
    let hot = structured(&hot[0]);
    let hot_out = node_voltage(hot, "out");
    assert!(
        hot_out < nominal_out,
        "netlist mode at 125 C must pull the output down as in schematic mode: \
         hot {hot_out} vs nominal {nominal_out}"
    );
    let hot_run = hot
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("hot run id");
    assert_ne!(
        hot_run, nominal_run,
        "a present temperature folds into the run id"
    );
}

#[test]
fn unknown_model_package_is_invalid_params() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            7,
            "simulate",
            "{\"name\":\"amp\",\"analysis\":\"op\",\"modelPackage\":\"acme\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(error_message(&responses[0]).contains("acme"));
}
