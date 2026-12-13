//! MCP `simulate` netlist mode with diode `.model` cards: OP against
//! the Shockley closed form (including the XTI temperature corner),
//! strict unsupported-parameter errors in the invalid-netlist `-32001`
//! shape, and the binder's named unknown-diode-model refusal. Failed
//! runs persist nothing.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

/// Bare current-source -> diode detector: `I1` forces 1 mA into
/// `D1(out, 0)`, so the closed form is a plain Shockley inversion at
/// the card's default thermal voltage (0.025852 V).
const DIODE_OP_NETLIST: &str = "\
diode detector
.model dmod D (IS=1e-14 N=1)
.subckt top out 0
I1 out 0 1m
D1 out 0 dmod
.ends top
";

/// The same detector with the XTI temperature exponent enabled.
const DIODE_OP_XTI_NETLIST: &str = "\
diode detector xti
.model dmod D (IS=1e-14 N=1 XTI=2)
.subckt top out 0
I1 out 0 1m
D1 out 0 dmod
.ends top
";

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-simulate-diode-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn diode_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "simulate-diode-demo",
        icstudio_project::ObjectId::new(0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc),
    )
    .unwrap();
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

/// Netlist mode binds the deck's diode card by name: the bare-detector
/// OP matches the closed form, and the XTI corner at 125 C moves it by
/// the saturation-current power law (the explicit thermal voltage is
/// never rescaled). Bands: the Moderate Newton band at ~0.65 V is
/// ~7e-7 V and the six-significant-digit summary rounding is <=5e-7 V,
/// so 1e-5 V carries ~8x margin over the derived bound (the CLI twin
/// of this test derives the same band).
#[test]
fn netlist_simulate_diode_model_op_matches_closed_form() {
    const BAND: f64 = 1e-5;
    const VT: f64 = 0.025_852;
    let root = diode_project();
    std::fs::write(root.join("diode_op.spice"), DIODE_OP_NETLIST).unwrap();
    std::fs::write(root.join("diode_xti.spice"), DIODE_OP_XTI_NETLIST).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            1,
            "simulate",
            "{\"netlist\":\"diode_op.spice\",\"analysis\":\"op\"}",
        )],
    );
    let summary = structured(&responses[0]);
    let expected = VT * (1e-3_f64 / 1e-14_f64 + 1.0).ln();
    let vd = node_voltage(summary, "out");
    assert!(vd < 1.0, "bare diode vd {vd} must be sane");
    assert!(
        (vd - expected).abs() <= BAND,
        "vd {vd} vs closed form {expected} outside band {BAND}"
    );
    let nominal_run = summary
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("run id")
        .to_string();
    assert!(nominal_run.starts_with("top-op-"), "{nominal_run}");

    // XTI corner: at 125 C (398.15 K) the saturation current grows by
    // `(398.15/300.15)^2`, dropping `vd` by ~14.6 mV under an unchanged
    // `Vt`, under its own run id.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "simulate",
            "{\"netlist\":\"diode_xti.spice\",\"analysis\":\"op\",\
             \"temperatureCelsius\":125}",
        )],
    );
    let hot = structured(&responses[0]);
    let is_hot = 1e-14_f64 * (398.15_f64 / 300.15_f64).powi(2);
    let expected_hot = VT * (1e-3_f64 / is_hot + 1.0).ln();
    let vd_hot = node_voltage(hot, "out");
    assert!(
        (vd_hot - expected_hot).abs() <= BAND,
        "hot vd {vd_hot} vs closed form {expected_hot} outside band {BAND}"
    );
    assert!(vd_hot < vd - 0.01, "hot vd {vd_hot} vs nominal {vd}");
    assert_ne!(
        hot.get("runId").and_then(JsonValue::as_str),
        Some(nominal_run.as_str())
    );

    // The XTI deck at nominal temperature reproduces the plain card:
    // `xti` only acts through a circuit temperature.
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "simulate",
            "{\"netlist\":\"diode_xti.spice\",\"analysis\":\"op\"}",
        )],
    );
    let nominal_xti = structured(&responses[0]);
    assert!(
        (node_voltage(nominal_xti, "out") - expected).abs() <= BAND,
        "nominal XTI vd {} vs closed form {expected}",
        node_voltage(nominal_xti, "out")
    );
    let _ = std::fs::remove_dir_all(root);
}

/// Card and binding failures surface in the existing shapes with
/// nothing persisted: an unsupported card parameter is the verbatim
/// card-parser error inside the invalid-netlist `-32001` refusal
/// (mirroring how this surface reports file-content errors), and an
/// undefined model name is the binder's named runtime refusal.
#[test]
fn netlist_simulate_diode_model_errors_are_named_and_persist_nothing() {
    let root = diode_project();
    std::fs::write(
        root.join("diode_eg.spice"),
        "diode detector\n\
         .model dmod D (IS=1e-14 N=1 EG=1.11)\n\
         .subckt top out 0\n\
         I1 out 0 1m\n\
         D1 out 0 dmod\n\
         .ends top\n",
    )
    .unwrap();
    std::fs::write(
        root.join("diode_unknown.spice"),
        "diode detector\n\
         .subckt top out 0\n\
         I1 out 0 1m\n\
         D1 out 0 nosuch\n\
         .ends top\n",
    )
    .unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let cases = [
        (
            "{\"netlist\":\"diode_eg.spice\",\"analysis\":\"op\",\"persist\":true}",
            "invalid netlist 'diode_eg.spice': unsupported diode model \
             parameter 'EG' in model 'dmod'",
        ),
        (
            "{\"netlist\":\"diode_unknown.spice\",\"analysis\":\"op\",\"persist\":true}",
            "unknown diode model 'nosuch' for instance 'D1'",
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
        assert!(
            !root.join(".icstudio/results").exists(),
            "failed diode run persisted a result set ({arguments})"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
