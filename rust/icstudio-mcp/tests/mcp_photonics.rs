//! Photonics MCP surface: `photonics.solve` for the slab, ring, and MZI
//! models, the 16/16/32 caps, persisted reports, and the documented error
//! codes.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{ObjectId, ProjectStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-photonics-{}-{}",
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

fn tool_call(id: u64, arguments: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"tools/call\",\"params\":{{\"name\":\"photonics.solve\",\"arguments\":{arguments}}}}}"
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

fn project() -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "photonics-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    root
}

fn slab_arguments(thickness_um: f64, extra: &str) -> String {
    format!(
        "{{\"model\":\"slab\",\"parameters\":{{\"nCore\":3.48,\"nClad\":1.44,\
         \"thicknessUm\":{thickness_um},\"wavelengthUm\":1.55{extra}}}}}"
    )
}

#[test]
fn slab_solve_needs_no_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(&server, &[tool_call(1, &slab_arguments(1.0, ""))]);
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("model").and_then(JsonValue::as_str),
        Some("slab")
    );
    let effective = summary
        .get("effectiveIndex")
        .and_then(JsonValue::as_f64)
        .expect("effective index");
    assert!(effective > 1.44 && effective < 3.48, "{effective}");
    let modes = summary.get("modes").unwrap().as_array().unwrap();
    assert!(!modes.is_empty());
    for mode in modes {
        let confinement = mode
            .get("confinementFactor")
            .and_then(JsonValue::as_f64)
            .unwrap();
        assert!(confinement > 0.0 && confinement < 1.0, "{confinement}");
        assert!(mode.get("normalizedFrequencyV").is_some());
        let polarization = mode
            .get("polarization")
            .and_then(JsonValue::as_str)
            .unwrap();
        assert_eq!(polarization, "TE");
    }
    assert_eq!(summary.get("converged"), Some(&JsonValue::Bool(true)));

    // TM is accepted and its fundamental index is below TE's.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            &slab_arguments(1.0, ",\"polarization\":\"tm\""),
        )],
    );
    let tm = structured(&responses[0])
        .get("effectiveIndex")
        .and_then(JsonValue::as_f64)
        .unwrap();
    assert!(tm < effective, "{tm} vs {effective}");
}

#[test]
fn ring_summary_reports_fsr_q_and_bounded_transmission() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "{\"model\":\"ring\",\"parameters\":{\"radiusUm\":10,\"groupIndex\":4.2,\
             \"lossDbPerCm\":2,\"couplingKappa\":0.1}}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("model").and_then(JsonValue::as_str),
        Some("ring")
    );
    let fsr_nm = summary.get("fsrNm").and_then(JsonValue::as_f64).unwrap();
    let expected = 1.55 * 1.55 / (4.2 * 2.0 * std::f64::consts::PI * 10.0) * 1000.0;
    assert!((fsr_nm - expected).abs() < 1e-3, "{fsr_nm} vs {expected}");
    assert!(summary.get("finesse").and_then(JsonValue::as_f64).unwrap() > 0.0);
    assert!(summary.get("qFactor").and_then(JsonValue::as_f64).unwrap() > 0.0);
    let resonances = summary.get("resonances").unwrap().as_array().unwrap();
    assert!(!resonances.is_empty());
    for resonance in resonances {
        assert!(resonance.get("wavelengthNm").is_some());
        assert!(resonance.get("order").is_some());
    }
    let transmission = summary.get("transmission").unwrap().as_array().unwrap();
    assert_eq!(transmission.len(), 32);
    for point in transmission {
        assert!(point.get("wavelengthNm").is_some());
        assert!(point.get("through").is_some());
        assert!(point.get("drop").is_some());
    }
    assert_eq!(summary.get("converged"), Some(&JsonValue::Bool(true)));
}

#[test]
fn mzi_summary_reports_the_fsr_and_conserved_ports() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "{\"model\":\"mzi\",\"parameters\":{\"deltaLUm\":100,\"groupIndex\":4.2}}",
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(
        summary.get("model").and_then(JsonValue::as_str),
        Some("mzi")
    );
    let fsr_nm = summary.get("fsrNm").and_then(JsonValue::as_f64).unwrap();
    let expected = 1.55 * 1.55 / (4.2 * 100.0) * 1000.0;
    assert!((fsr_nm - expected).abs() < 1e-4, "{fsr_nm} vs {expected}");
    let transmission = summary.get("transmission").unwrap().as_array().unwrap();
    assert_eq!(transmission.len(), 32);
    for point in transmission {
        let bar = point.get("bar").and_then(JsonValue::as_f64).unwrap();
        let cross = point.get("cross").and_then(JsonValue::as_f64).unwrap();
        assert!((bar + cross - 1.0).abs() < 1e-6, "{bar} + {cross}");
    }
    assert_eq!(summary.get("converged"), Some(&JsonValue::Bool(true)));
}

#[test]
fn the_mode_resonance_and_transmission_caps_hold() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            // A 10 um core carries far more than 16 modes.
            tool_call(5, &slab_arguments(10.0, "")),
            // A small ring over a 2 um span carries far more than 16
            // resonances.
            tool_call(
                6,
                "{\"model\":\"ring\",\"parameters\":{\"radiusUm\":2,\"groupIndex\":4.2,\
                 \"spanNm\":2000}}",
            ),
        ],
    );
    let modes = structured(&responses[0])
        .get("modes")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(modes.len(), 16);
    let ring = structured(&responses[1]);
    let resonances = ring.get("resonances").unwrap().as_array().unwrap();
    assert_eq!(resonances.len(), 16);
    assert_eq!(
        ring.get("transmission").unwrap().as_array().unwrap().len(),
        32
    );
}

#[test]
fn bad_models_and_parameters_are_invalid_params() {
    let server = McpServer::new(unique_temp(), None);
    let cases = [
        "{\"model\":\"laser\",\"parameters\":{}}",
        "{\"model\":\"slab\"}",
        "{\"model\":\"slab\",\"parameters\":[]}",
        "{\"model\":\"slab\",\"parameters\":{}}",
        // nCore below the cladding cannot guide.
        "{\"model\":\"slab\",\"parameters\":{\"nCore\":1.4,\"nClad\":1.44,\
         \"thicknessUm\":1,\"wavelengthUm\":1.55}}",
        // Zero thickness, bad polarization, unknown field.
        "{\"model\":\"slab\",\"parameters\":{\"nCore\":3.48,\"nClad\":1.44,\
         \"thicknessUm\":0,\"wavelengthUm\":1.55}}",
        "{\"model\":\"slab\",\"parameters\":{\"nCore\":3.48,\"nClad\":1.44,\
         \"thicknessUm\":1,\"wavelengthUm\":1.55,\"polarization\":\"circular\"}}",
        "{\"model\":\"slab\",\"parameters\":{\"nCore\":3.48,\"nClad\":1.44,\
         \"thicknessUm\":1,\"wavelengthUm\":1.55,\"bogus\":1}}",
        // Ring and MZI validation.
        "{\"model\":\"ring\",\"parameters\":{\"radiusUm\":0,\"groupIndex\":4.2}}",
        "{\"model\":\"ring\",\"parameters\":{\"radiusUm\":10}}",
        "{\"model\":\"ring\",\"parameters\":{\"radiusUm\":10,\"groupIndex\":4.2,\
         \"couplingKappa\":2}}",
        "{\"model\":\"ring\",\"parameters\":{\"radiusUm\":10,\"groupIndex\":4.2,\
         \"spanNm\":-1}}",
        "{\"model\":\"mzi\",\"parameters\":{\"deltaLUm\":0,\"groupIndex\":4.2}}",
        "{\"model\":\"mzi\",\"parameters\":{\"deltaLUm\":100,\"groupIndex\":4.2},\
         \"persist\":\"yes\"}",
    ];
    let requests: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, arguments))
        .collect();
    let responses = serve(&server, &requests);
    for (response, arguments) in responses.iter().zip(&cases) {
        assert_eq!(error_code(response), -32602, "{arguments}");
    }
}

#[test]
fn persist_writes_the_full_json_deterministically() {
    let root = project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = "{\"model\":\"ring\",\"parameters\":{\"radiusUm\":10,\"groupIndex\":4.2,\
                     \"lossDbPerCm\":2,\"couplingKappa\":0.1},\"persist\":true}";
    let responses = serve(&server, &[tool_call(20, arguments)]);
    let summary = structured(&responses[0]);
    let run = summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id")
        .to_string();
    assert!(run.starts_with("ring-photonics-"), "{run}");
    let path = root
        .join(".icstudio/photonics")
        .join(&run)
        .join("result.json");
    let full = parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(full.get("model").and_then(JsonValue::as_str), Some("ring"));
    assert_eq!(
        full.get("transmission").unwrap().as_array().unwrap().len(),
        256
    );
    assert!(
        !full
            .get("resonances")
            .unwrap()
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(full.get("parameters").unwrap().get("radiusUm").is_some());
    // The same inputs produce the same run id.
    let responses = serve(&server, &[tool_call(21, arguments)]);
    assert_eq!(
        structured(&responses[0])
            .get("persistedRun")
            .and_then(JsonValue::as_str),
        Some(run.as_str())
    );
}

#[test]
fn persist_without_an_active_project_is_unavailable() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(
            22,
            "{\"model\":\"mzi\",\"parameters\":{\"deltaLUm\":100,\"groupIndex\":4.2},\
             \"persist\":true}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
}
