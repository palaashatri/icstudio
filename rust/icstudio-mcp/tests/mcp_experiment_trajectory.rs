//! MCP `experiment.*` PAC/PXF/PNoise trajectory selection
//! (`pacSteps`/`pxfSteps`/`pnoiseSteps`): absent or explicit 0
//! keeps the HB trajectory (legacy run identity and history
//! descriptor byte-identical); > 0 selects the PSS shooting
//! trajectory with that many steps per LO period, mirrored from
//! the project validator's pure-value bounds (0, or
//! `4*harmonics+1..=20000`). Covers the analytic PAC/PXF/PNoise
//! PSS-trajectory measures (persisted manifests and descriptor
//! hashes), a pulse-LO PAC circuit (HB refuses by name per
//! corner; PSS runs), the steps validation matrix
//! (`-32602`-before-`-32003`, steps-alone grouping, steps-vs-prior
//! mutual exclusions, steps last within each mode stage), saved
//! synthesis equality with direct calls (including explicit-0
//! round-trip), and the additive `tools/list` schemas.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_results::ResultStore;
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-experiment-trajectory-{label}-{}-{}",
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
        .expect("integer code")
        .as_i64()
        .expect("integer code")
}

fn error_message(response: &JsonValue) -> &str {
    response
        .get("error")
        .expect("error response")
        .get("message")
        .expect("string message")
        .as_str()
        .expect("string message")
}

/// Analytic `k = 0` output magnitude of the probe-driven RC
/// network at `frequency` (Hz) with series resistance `r` (ohms)
/// into 1 uF (the `mcp_experiment_pac` derivation). The circuit
/// is LTI, so both trajectory modes solve the same `k = 0`
/// block; the 1e-4 relative band covers the six-significant-digit
/// rendering and the `GMIN` shunt.
fn analytic_out_magnitude(frequency: f64, resistance: f64) -> f64 {
    let omega_tau = 2.0 * std::f64::consts::PI * frequency * resistance * 1e-6;
    1.0 / (1.0 + omega_tau * omega_tau).sqrt()
}

const REL_BAND: f64 = 1e-4;

fn rel_close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= REL_BAND * expected.abs()
}

const PAC5: &str = "\"pacPeriod\":1e-3,\"pacHarmonics\":3,\
    \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2";

const PXF6: &str = "\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\
    \"pxfInputSources\":[\"APROBE\"],\
    \"pxfStartFrequency\":300,\"pxfStopFrequency\":1700,\"pxfPoints\":2";

const PNOISE3: &str = "\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\"pnoiseFreq\":300";

/// Sine-RC schematic with a distinct zero-volt probe source in
/// series between the LO node and the RC input (the
/// `mcp_experiment_pac` fixture); `waveform` parameterizes the LO
/// source (sine for the analytic runs, pulse for the pulse test).
fn rcpac(waveform: &str) -> Schematic {
    Schematic::new("rcpac")
        .unwrap()
        .with_port("lo")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive(
                "APROBE",
                DeviceKind::VoltageSource,
                nets(&["lo", "in"]),
                "0",
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("ZLO", DeviceKind::VoltageSource, nets(&["lo", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", waveform)
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("C1", DeviceKind::Capacitor, nets(&["out", "0"]), "1u").unwrap(),
        )
        .unwrap()
}

/// PXF fixture (the `mcp_experiment_pxf` shape): voltage probe
/// `APROBE` in series at the RC input plus current probe
/// `IPROBE` from `out` to ground.
fn rcpxf() -> Schematic {
    Schematic::new("rcpxf")
        .unwrap()
        .with_port("lo")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive(
                "APROBE",
                DeviceKind::VoltageSource,
                nets(&["lo", "in"]),
                "0",
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("ZLO", DeviceKind::VoltageSource, nets(&["lo", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "sine:0,1,1k,0,0")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "IPROBE",
                DeviceKind::CurrentSource,
                nets(&["out", "0"]),
                "0",
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("C1", DeviceKind::Capacitor, nets(&["out", "0"]), "1u").unwrap(),
        )
        .unwrap()
}

/// Sine-driven resistive divider (the `mcp_experiment_pnoise`
/// fixture).
fn rpnoise() -> Schematic {
    Schematic::new("rpnoise")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("lo")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("ZLO", DeviceKind::VoltageSource, nets(&["lo", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "sine:0,1,1k,0,0")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["lo", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "rval").unwrap(),
        )
        .unwrap()
}

fn project(label: &str, schematic: Schematic, demo: &str, id_hi: u64) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        demo,
        icstudio_project::ObjectId::new(id_hi, 0x8888_9999_aaaa_bbbb),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &schematic).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn corner_values(body: &JsonValue) -> Vec<f64> {
    body.get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array")
        .iter()
        .map(|corner| {
            assert_eq!(corner.get("error"), Some(&JsonValue::Null));
            corner
                .get("value")
                .and_then(JsonValue::as_f64)
                .expect("corner value")
        })
        .collect()
}

fn persisted_run_id(body: &JsonValue) -> String {
    body.get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id")
        .to_string()
}

fn corners_args(schematic: &str, fragment: &str) -> String {
    format!(
        "{{\"schematic\":\"{schematic}\",\"param\":\"rval\",\"values\":[\"1k\"],\
         \"measure\":\"out\",{fragment},\"persist\":true}}"
    )
}

#[test]
fn pac_pss_trajectory_matches_analytic_and_hashes_steps_member() {
    let root = project(
        "pac",
        rcpac("sine:0,1,1k,0,0"),
        "experiment-trajectory-pac-demo",
        0x4444_5555_6666_7777,
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.corners",
                &corners_args("rcpac", &format!("{PAC5},\"pacSteps\":128")),
            ),
            tool_call(2, "experiment.corners", &corners_args("rcpac", PAC5)),
            tool_call(
                3,
                "experiment.corners",
                &corners_args("rcpac", &format!("{PAC5},\"pacSteps\":0")),
            ),
            tool_call(
                4,
                "experiment.history",
                "{\"schematic\":\"rcpac\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let exact = analytic_out_magnitude(300.0, 1000.0);
    for response in &responses[..3] {
        let values = corner_values(structured(response));
        assert!(
            rel_close(values[0], exact),
            "k0 magnitude {} vs analytic {exact} ({response:?})",
            values[0]
        );
    }
    // Persisted PSS run: a `pac` manifest whose k=0 signal is the
    // analytic carrier over the full input-frequency axis.
    let pss_run_id = persisted_run_id(structured(&responses[0]));
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&pss_run_id))
        .unwrap_or_else(|error| panic!("open persisted run {pss_run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pac");
    let carrier = stored
        .signals()
        .get("out|sb+0|mag|")
        .expect("persisted k=0 signal");
    assert_eq!(carrier.axis, vec![300.0, 1700.0]);
    for (value, frequency) in carrier.values.iter().zip([300.0, 1700.0]) {
        let analytic = analytic_out_magnitude(frequency, 1000.0);
        assert!(
            rel_close(*value, analytic),
            "persisted pss k0 {value} vs analytic {analytic} at {frequency} Hz"
        );
    }
    // Absent and explicit 0 are the HB legacy: byte-identical run
    // id, and both differ from the PSS run id.
    let absent_id = persisted_run_id(structured(&responses[1]));
    let zero_id = persisted_run_id(structured(&responses[2]));
    assert_eq!(
        zero_id, absent_id,
        "pacSteps 0 must reproduce the omitted run id"
    );
    assert_ne!(pss_run_id, absent_id, "pacSteps > 0 must change the run id");
    // History descriptors: the steps member appears only for the
    // PSS trajectory, after `pacPoints`; absent and explicit 0
    // hash the legacy descriptor byte-identically.
    let num = icstudio_project::experiment_history_number;
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rcpac",
        "rval",
        &["1k".to_string()],
        "out",
    );
    let mut expected_hb = legacy.trim_end_matches('}').to_string();
    expected_hb.push_str(&format!(
        ",\"pacPeriod\":{},\"pacHarmonics\":3,\"pacStartFrequency\":{},\
         \"pacStopFrequency\":{},\"pacPoints\":2}}",
        num(1e-3),
        num(300.0),
        num(1700.0)
    ));
    let mut expected_pss = expected_hb.trim_end_matches('}').to_string();
    expected_pss.push_str(",\"pacSteps\":128}");
    let entries = structured(&responses[3])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&expected_pss).as_str()),
        "pss descriptor: {expected_pss}"
    );
    for entry in &entries[1..] {
        assert_eq!(
            entry.get("inputHash").and_then(JsonValue::as_str),
            Some(icstudio_project::experiment_history_input_hash(&expected_hb).as_str()),
            "hb descriptor: {expected_hb}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pxf_pss_trajectory_first_probe_matches_pac_pss_band() {
    // PAC PSS reference value on the single-probe RC fixture.
    let pac_root = project(
        "pxf-pac",
        rcpac("sine:0,1,1k,0,0"),
        "experiment-trajectory-pxf-pac-demo",
        0x1111_2222_3333_4444,
    );
    let pac_server = McpServer::new(pac_root.clone(), Some(pac_root.clone()));
    let pac_responses = serve(
        &pac_server,
        &[tool_call(
            1,
            "experiment.corners",
            &format!(
                "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
                 \"measure\":\"out\",{PAC5},\"pacSteps\":128}}"
            ),
        )],
    );
    let pac_pss_value = corner_values(structured(&pac_responses[0]))[0];

    let root = project(
        "pxf",
        rcpxf(),
        "experiment-trajectory-pxf-demo",
        0x5555_6666_7777_8888,
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.corners",
                &corners_args("rcpxf", &format!("{PXF6},\"pxfSteps\":128")),
            ),
            tool_call(2, "experiment.corners", &corners_args("rcpxf", PXF6)),
            tool_call(
                3,
                "experiment.corners",
                &corners_args("rcpxf", &format!("{PXF6},\"pxfSteps\":0")),
            ),
            tool_call(
                4,
                "experiment.history",
                "{\"schematic\":\"rcpxf\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let exact = analytic_out_magnitude(300.0, 1000.0);
    let pss_value = corner_values(structured(&responses[0]))[0];
    assert!(
        rel_close(pss_value, exact),
        "pxf pss first-probe k0 {pss_value} vs analytic {exact}"
    );
    assert!(
        rel_close(pss_value, pac_pss_value),
        "pxf pss first-probe k0 {pss_value} vs pac pss {pac_pss_value}"
    );
    // Persisted PXF PSS run: the manifest analysis is `pxf`.
    let pss_run_id = persisted_run_id(structured(&responses[0]));
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&pss_run_id))
        .unwrap_or_else(|error| panic!("open persisted run {pss_run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pxf");
    // Absent == explicit 0 run id; PSS differs.
    let absent_id = persisted_run_id(structured(&responses[1]));
    let zero_id = persisted_run_id(structured(&responses[2]));
    assert_eq!(
        zero_id, absent_id,
        "pxfSteps 0 must reproduce the omitted run id"
    );
    assert_ne!(pss_run_id, absent_id, "pxfSteps > 0 must change the run id");
    // Descriptor: `pxfSteps` member after `pxfPoints`, PSS only.
    let num = icstudio_project::experiment_history_number;
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rcpxf",
        "rval",
        &["1k".to_string()],
        "out",
    );
    let mut expected_pss = legacy.trim_end_matches('}').to_string();
    expected_pss.push_str(&format!(
        ",\"pxfPeriod\":{},\"pxfHarmonics\":3,\"pxfInputSources\":[\"APROBE\"],\
         \"pxfStartFrequency\":{},\"pxfStopFrequency\":{},\"pxfPoints\":2,\"pxfSteps\":128}}",
        num(1e-3),
        num(300.0),
        num(1700.0)
    ));
    let entries = structured(&responses[3])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&expected_pss).as_str()),
        "pxf pss descriptor: {expected_pss}"
    );
    let _ = std::fs::remove_dir_all(pac_root);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pnoise_pss_trajectory_density_matches_analytic_band() {
    let root = project(
        "pnoise",
        rpnoise(),
        "experiment-trajectory-pnoise-demo",
        0x7777_8888_9999_aaaa,
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.corners",
                &corners_args("rpnoise", &format!("{PNOISE3},\"pnoiseSteps\":128")),
            ),
            tool_call(2, "experiment.corners", &corners_args("rpnoise", PNOISE3)),
            tool_call(
                3,
                "experiment.corners",
                &corners_args("rpnoise", &format!("{PNOISE3},\"pnoiseSteps\":0")),
            ),
            tool_call(
                4,
                "experiment.history",
                "{\"schematic\":\"rpnoise\",\"kind\":\"corners\"}",
            ),
        ],
    );
    // Analytic density: sqrt(4*k*T*Rth), Rth = 1k||1k = 500 ohm
    // (the `mcp_experiment_pnoise` derivation; LTI divider, so the
    // PSS trajectory carries the same density as HB).
    let exact = (4.0f64 * 1.380_649e-23 * 300.15 * 500.0).sqrt();
    for response in &responses[..3] {
        let values = corner_values(structured(response));
        assert!(
            rel_close(values[0], exact),
            "density {} vs analytic {exact} ({response:?})",
            values[0]
        );
    }
    let pss_run_id = persisted_run_id(structured(&responses[0]));
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&pss_run_id))
        .unwrap_or_else(|error| panic!("open persisted run {pss_run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pnoise");
    let absent_id = persisted_run_id(structured(&responses[1]));
    let zero_id = persisted_run_id(structured(&responses[2]));
    assert_eq!(
        zero_id, absent_id,
        "pnoiseSteps 0 must reproduce the omitted run id"
    );
    assert_ne!(
        pss_run_id, absent_id,
        "pnoiseSteps > 0 must change the run id"
    );
    // Descriptor: `pnoiseSteps` member after `pnoiseFreq`, PSS only.
    let num = icstudio_project::experiment_history_number;
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rpnoise",
        "rval",
        &["1k".to_string()],
        "out",
    );
    let mut expected_pss = legacy.trim_end_matches('}').to_string();
    expected_pss.push_str(&format!(
        ",\"pnoisePeriod\":{},\"pnoiseHarmonics\":3,\"pnoiseFreq\":{},\"pnoiseSteps\":128}}",
        num(1e-3),
        num(300.0)
    ));
    let entries = structured(&responses[3])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&expected_pss).as_str()),
        "pnoise pss descriptor: {expected_pss}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pulse_lo_pac_runs_only_on_the_pss_trajectory() {
    // Trapezoid LO (the simulate pulse fixture): HB refuses the
    // pulse LO by name per corner; the PSS trajectory runs and
    // the LTI k=0 carrier is the same analytic RC transfer.
    let root = project(
        "pulse",
        rcpac("pulse:0,1,0,1e-5,4.8e-4,1e-3"),
        "experiment-trajectory-pulse-demo",
        0x9999_aaaa_bbbb_cccc,
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let args = |fragment: &str| {
        format!(
            "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",{fragment}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &args(PAC5)),
            tool_call(
                2,
                "experiment.corners",
                &args(&format!("{PAC5},\"pacSteps\":0")),
            ),
            tool_call(
                3,
                "experiment.corners",
                &args(&format!("{PAC5},\"pacSteps\":400")),
            ),
        ],
    );
    for response in &responses[..2] {
        let body = structured(response);
        let corners = body
            .get("corners")
            .and_then(JsonValue::as_array)
            .expect("corners array");
        let error = corners[0]
            .get("error")
            .and_then(JsonValue::as_str)
            .unwrap_or_else(|| panic!("pulse corner error expected: {body:?}"));
        assert!(
            error.contains("pulse"),
            "pulse refusal must name the pulse LO: {error}"
        );
    }
    let values = corner_values(structured(&responses[2]));
    let exact = analytic_out_magnitude(300.0, 1000.0);
    assert!(
        rel_close(values[0], exact),
        "pulse pac pss k0 {} vs analytic {exact}",
        values[0]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn trajectory_steps_validation_is_32602_before_the_active_project_check() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    let base =
        "{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"";
    let driven = "\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6";
    // (suffix, expected fragments, forbidden fragments), all on
    // experiment.corners against the unconfigured server.
    let mut cases: Vec<(String, Vec<String>, Vec<String>)> = Vec::new();
    macro_rules! push_case {
        ($suffix:expr, $fragments:expr, $forbidden:expr $(,)?) => {
            cases.push((
                $suffix,
                $fragments
                    .iter()
                    .map(|fragment: &&str| fragment.to_string())
                    .collect(),
                $forbidden
                    .iter()
                    .map(|fragment: &&str| fragment.to_string())
                    .collect(),
            ))
        };
    }
    // Shape refusals per mode (simulate precedent wording), the
    // validator-mirrored cap and floor, and steps-alone grouping.
    for (key, group, harmonics_label, period_key) in [
        ("pacSteps", PAC5, "pacHarmonics", "pacPeriod"),
        ("pxfSteps", PXF6, "pxfHarmonics", "pxfPeriod"),
        ("pnoiseSteps", PNOISE3, "pnoiseHarmonics", "pnoisePeriod"),
    ] {
        for value in ["\"128\"", "-1", "1.5", "null", "true"] {
            push_case!(format!(",{group},\"{key}\":{value}"), &[key], &[],);
        }
        push_case!(
            format!(",{group},\"{key}\":20001"),
            &[key, "must be between 0 and 20000"],
            &[],
        );
        let floor_fragment = format!("(4*{harmonics_label} + 1)");
        cases.push((
            format!(",{group},\"{key}\":12"),
            vec![
                key.to_string(),
                "must be 0 or at least 13".to_string(),
                floor_fragment,
            ],
            vec![],
        ));
        let grouping_fragment = format!("'{key}' requires '{period_key}'");
        cases.push((format!(",\"{key}\":128"), vec![grouping_fragment], vec![]));
    }
    // Mutual exclusions driven by steps presence alone (spelling
    // gains the steps suffix), and cross-mode precedence.
    push_case!(
        format!(",{driven},\"pacSteps\":128"),
        &["'pssPeriod'/'pacPeriod'", "mutually exclusive", "/pacSteps"],
        &[],
    );
    push_case!(
        ",\"noiseFreq\":300,\"pxfSteps\":128".to_string(),
        &["'noiseFreq'/'pxfPeriod'", "mutually exclusive", "/pxfSteps"],
        &[],
    );
    push_case!(
        format!(",{driven},\"pnoiseSteps\":128"),
        &[
            "'pssPeriod'/'pnoisePeriod'",
            "mutually exclusive",
            "/pnoiseSteps"
        ],
        &[],
    );
    push_case!(
        format!(",{PAC5},\"pacSteps\":128,{PXF6},\"pxfSteps\":128"),
        &["'pacPeriod'/'pxfPeriod'", "/pacSteps", "/pxfSteps"],
        &[],
    );
    push_case!(
        format!(",{PXF6},\"pxfSteps\":128,{PNOISE3},\"pnoiseSteps\":128"),
        &["'pxfPeriod'/'pnoisePeriod'", "/pxfSteps", "/pnoiseSteps"],
        &[],
    );
    push_case!(
        format!(",{PAC5},\"pacSteps\":128,{PNOISE3},\"pnoiseSteps\":128"),
        &["'pacPeriod'/'pnoisePeriod'", "/pacSteps", "/pnoiseSteps"],
        &[],
    );
    // Steps sub-stage is last within each mode stage: an earlier
    // same-stage refusal (progression / DC-crossing) wins over an
    // invalid steps value.
    push_case!(
        ",\"pacPeriod\":1e-3,\"pacHarmonics\":3,\"pacStartFrequency\":1700,\
         \"pacStopFrequency\":300,\"pacPoints\":2,\"pacSteps\":12"
            .to_string(),
        &["'pacStopFrequency' must be greater than or equal to"],
        &["must be 0 or at least"],
    );
    push_case!(
        ",\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\"pxfInputSources\":[\"APROBE\"],\
         \"pxfStartFrequency\":1000,\"pxfStopFrequency\":1000,\"pxfPoints\":1,\
         \"pxfSteps\":12"
            .to_string(),
        &["must not cross DC"],
        &["must be 0 or at least"],
    );
    push_case!(
        ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\"pnoiseFreq\":1000,\
         \"pnoiseSteps\":20001"
            .to_string(),
        &["must not cross DC"],
        &["must be between 0 and 20000"],
    );

    let mut requests: Vec<String> = Vec::new();
    let mut expectations: Vec<(i64, Vec<String>, Vec<String>)> = Vec::new();
    for (suffix, fragments, forbidden) in &cases {
        requests.push(tool_call(
            requests.len() as u64 + 1,
            "experiment.corners",
            &format!("{base}{suffix}}}"),
        ));
        expectations.push((-32602, fragments.clone(), forbidden.clone()));
    }
    // Valid steps arguments pass validation and reach -32003.
    for suffix in [
        format!(",{PAC5},\"pacSteps\":0"),
        format!(",{PAC5},\"pacSteps\":128"),
        format!(",{PXF6},\"pxfSteps\":0"),
        format!(",{PXF6},\"pxfSteps\":128"),
        format!(",{PNOISE3},\"pnoiseSteps\":0"),
        format!(",{PNOISE3},\"pnoiseSteps\":128"),
    ] {
        requests.push(tool_call(
            requests.len() as u64 + 1,
            "experiment.corners",
            &format!("{base}{suffix}}}"),
        ));
        expectations.push((-32003, vec!["ICSTUDIO_ACTIVE_PROJECT".to_string()], vec![]));
    }
    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), expectations.len());
    for (response, (code, fragments, forbidden)) in responses.iter().zip(&expectations) {
        assert_eq!(error_code(response), *code, "{response:?}");
        for fragment in fragments {
            assert!(
                error_message(response).contains(fragment.as_str()),
                "{fragment} in: {}",
                error_message(response)
            );
        }
        for fragment in forbidden {
            assert!(
                !error_message(response).contains(fragment.as_str()),
                "{fragment} must not appear in: {}",
                error_message(response)
            );
        }
    }
}

#[test]
fn saved_trajectory_runs_equal_direct_including_explicit_zero() {
    let root = project(
        "saved",
        rcpac("sine:0,1,1k,0,0"),
        "experiment-trajectory-saved-demo",
        0x2222_3333_4444_5555,
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // PAC PSS direct vs saved.
    let direct_pss = corners_args("rcpac", &format!("{PAC5},\"pacSteps\":128"));
    let direct_zero = corners_args("rcpac", &format!("{PAC5},\"pacSteps\":0"));
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_pss),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pac-pss\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PAC5},\"pacSteps\":128,\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"pac-pss\"}"),
            tool_call(
                4,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pac-zero\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PAC5},\"pacSteps\":0,\"persist\":true}}}}}}"
                ),
            ),
            tool_call(5, "experiment.run", "{\"name\":\"pac-zero\"}"),
            tool_call(6, "experiment.corners", &direct_zero),
            tool_call(7, "experiment.show", "{\"name\":\"pac-zero\"}"),
        ],
    );
    assert_eq!(
        structured(&responses[2]),
        structured(&responses[0]),
        "saved pacSteps run differs from the direct call"
    );
    assert_eq!(
        structured(&responses[4]),
        structured(&responses[5]),
        "saved explicit-0 run differs from the direct call"
    );
    // The stored document keeps the explicit 0 verbatim.
    let shown = icstudio_project::experiment_canonical_json(structured(&responses[6]));
    assert!(shown.contains("\"pacSteps\":0"), "stored spec: {shown}");

    // PXF and PNoise saved PSS spots (saved == direct).
    let pxf_root = project(
        "saved-pxf",
        rcpxf(),
        "experiment-trajectory-saved-pxf-demo",
        0x3333_4444_5555_6666,
    );
    let pxf_server = McpServer::new(pxf_root.clone(), Some(pxf_root.clone()));
    let pxf_responses = serve(
        &pxf_server,
        &[
            tool_call(
                1,
                "experiment.corners",
                &corners_args("rcpxf", &format!("{PXF6},\"pxfSteps\":128")),
            ),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pxf-pss\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcpxf\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PXF6},\"pxfSteps\":128,\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"pxf-pss\"}"),
        ],
    );
    assert_eq!(
        structured(&pxf_responses[2]),
        structured(&pxf_responses[0]),
        "saved pxfSteps run differs from the direct call"
    );

    let pnoise_root = project(
        "saved-pnoise",
        rpnoise(),
        "experiment-trajectory-saved-pnoise-demo",
        0x4444_5555_6666_7777,
    );
    let pnoise_server = McpServer::new(pnoise_root.clone(), Some(pnoise_root.clone()));
    let pnoise_responses = serve(
        &pnoise_server,
        &[
            tool_call(
                1,
                "experiment.corners",
                &corners_args("rpnoise", &format!("{PNOISE3},\"pnoiseSteps\":128")),
            ),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pnoise-pss\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PNOISE3},\"pnoiseSteps\":128,\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"pnoise-pss\"}"),
        ],
    );
    assert_eq!(
        structured(&pnoise_responses[2]),
        structured(&pnoise_responses[0]),
        "saved pnoiseSteps run differs from the direct call"
    );
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(pxf_root);
    let _ = std::fs::remove_dir_all(pnoise_root);
}

#[test]
fn experiment_tools_list_the_trajectory_steps_properties_additively() {
    let root = unique_temp("tools-list");
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    for name in [
        "experiment.corners",
        "experiment.montecarlo",
        "experiment.optimize",
        "experiment.sensitivity",
        "experiment.yield",
    ] {
        let tool = tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some(name))
            .unwrap_or_else(|| panic!("{name} tool"));
        // The run tools append one history line per completed run, so
        // they are not read-only annotations.
        assert_eq!(
            tool.get("annotations")
                .and_then(|annotations| annotations.get("readOnlyHint")),
            Some(&JsonValue::Bool(false)),
            "{name}: {tool:?}"
        );
        let schema = tool.get("inputSchema").expect("inputSchema");
        let properties = schema.get("properties").expect("properties");
        for field in ["pacSteps", "pxfSteps", "pnoiseSteps"] {
            let property = properties
                .get(field)
                .unwrap_or_else(|| panic!("{name} {field} property"));
            assert_eq!(
                property.get("type").and_then(JsonValue::as_str),
                Some("integer"),
                "{name} {field}: {property:?}"
            );
        }
        // Placement: each steps property immediately after its
        // mode's points/freq property (for PAC, after `pacPoints`;
        // for PXF and PNoise the autonomous experiment slice
        // inserted `pxfAutonomous`/`pnoiseAutonomous` between the
        // points/sideband property and the steps property, so the
        // steps property immediately follows the autonomous one).
        let JsonValue::Object(object) = properties else {
            panic!("properties object: {properties:?}");
        };
        let keys: Vec<&str> = object.iter().map(|(name, _)| name).collect();
        let index_of = |key: &str| {
            keys.iter()
                .position(|name| *name == key)
                .unwrap_or_else(|| panic!("{key} in {keys:?}"))
        };
        assert_eq!(
            index_of("pacSteps"),
            index_of("pacPoints") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pxfAutonomous"),
            index_of("pxfPoints") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pxfSteps"),
            index_of("pxfAutonomous") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pnoiseAutonomous"),
            index_of("pnoiseConversionSideband") + 1,
            "{name}: {keys:?}"
        );
        assert_eq!(
            index_of("pnoiseSteps"),
            index_of("pnoiseAutonomous") + 1,
            "{name}: {keys:?}"
        );
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        for field in ["pacSteps", "pxfSteps", "pnoiseSteps"] {
            assert!(!required.contains(&field), "{name}: {required:?}");
        }
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        for fragment in [
            "pacSteps",
            "pxfSteps",
            "pnoiseSteps",
            "PSS trajectory",
            "pulse LO only in PSS mode",
            "HB-only legacy default",
            "20000",
        ] {
            assert!(
                description.contains(fragment),
                "{name} description missing {fragment}: {description}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
}
