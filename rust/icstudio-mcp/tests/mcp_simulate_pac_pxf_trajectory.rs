//! MCP `simulate` `pacSteps`/`pxfSteps` trajectory selection:
//! `0`/absent keeps the HB trajectory (legacy run identity
//! byte-identical); `> 0` selects the PSS shooting trajectory
//! with that many steps per LO period. The sine fixtures are
//! linear RC networks, so the `k = 0` sideband matches the
//! analytic RC transfer in both trajectory modes (the Jacobian
//! is constant for an LTI circuit, so the trajectory mode does
//! not move the `k = 0` carrier); bands are derived in-test
//! (see [`analytic_out_magnitude`]). Also covers a pulse-LO
//! circuit (HB refuses by name; PSS trajectory runs), the
//! `-32602`-before-`-32003` validation matrix (including stray
//! steps arguments), the core step caps as named runtime
//! refusals, and the additive `tools/list` schema. Experiments
//! accept the trajectory steps through their
//! `pacSteps`/`pxfSteps`/`pnoiseSteps` keys.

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
        "icstudio-mcp-simulate-trajectory-{label}-{}-{}",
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
        .expect("error response")
        .get("message")
        .expect("error message")
        .as_str()
        .expect("string message")
}

/// Analytic `k = 0` output magnitude of the probe-driven RC
/// network (unit probe phasor sets `in` to 1 V small-signal):
/// `|V(out)| = 1 / sqrt(1 + (omega*R*C)^2)`, `C = 1 uF`. Band:
/// the circuit is LTI, so both trajectory modes solve the same
/// `k = 0` block; the summary renders six significant digits
/// (abs error <= 5e-7 here), so the `1e-5` band covers the
/// rendering and the `GMIN` shunt perturbation (~1e-9) with
/// margin in either mode.
fn analytic_out_magnitude(frequency: f64, resistance: f64) -> f64 {
    let omega_tau = 2.0 * std::f64::consts::PI * frequency * resistance * 1e-6;
    1.0 / (1.0 + omega_tau * omega_tau).sqrt()
}

const ANALYTIC_BAND: f64 = 1e-5;

fn signal_named<'a>(summary: &'a JsonValue, name: &str) -> &'a JsonValue {
    summary
        .get("signals")
        .and_then(JsonValue::as_array)
        .expect("signals array")
        .iter()
        .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some(name))
        .unwrap_or_else(|| panic!("signal '{name}' in {summary:?}"))
}

fn assert_out_analytic(summary: &JsonValue, label: &str) {
    let out = signal_named(summary, "out|mag|");
    for (field, frequency) in [("first", 300.0), ("last", 1700.0)] {
        let value = out
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {out:?}"));
        let exact = analytic_out_magnitude(frequency, 1000.0);
        assert!(
            (value - exact).abs() <= ANALYTIC_BAND,
            "{label} k0 out {field} {value} vs analytic {exact} at {frequency} Hz"
        );
    }
}

fn assert_no_trajectory_keys(block: &JsonValue, label: &str) {
    for key in [
        "trajectory",
        "trajectorySteps",
        "trajectoryPhaseTime",
        "pssPeriodEvaluations",
    ] {
        assert!(
            block.get(key).is_none(),
            "{label} HB block must not carry '{key}': {block:?}"
        );
    }
}

fn assert_pss_trajectory_keys(block: &JsonValue, steps: i64, label: &str) {
    assert_eq!(
        block.get("trajectory").and_then(JsonValue::as_str),
        Some("pss"),
        "{label} {block:?}"
    );
    assert_eq!(
        block.get("trajectorySteps").and_then(JsonValue::as_i64),
        Some(steps),
        "{label} {block:?}"
    );
    assert!(
        block
            .get("trajectoryPhaseTime")
            .and_then(JsonValue::as_f64)
            .is_some(),
        "{label} trajectoryPhaseTime in {block:?}"
    );
    let evaluations = block
        .get("pssPeriodEvaluations")
        .and_then(JsonValue::as_i64)
        .unwrap_or_else(|| panic!("{label} pssPeriodEvaluations in {block:?}"));
    assert!(evaluations >= 1, "{label} period evaluations {evaluations}");
    // On the PSS trajectory the sample count IS the step count.
    assert_eq!(
        block.get("samplesPerPeriod").and_then(JsonValue::as_i64),
        Some(steps),
        "{label} {block:?}"
    );
}

/// Sine-RC schematic (the `mcp_simulate_pac` shape): `APROBE`
/// zero-volt probe in series between the LO node and the RC
/// input, `ZLO` 1 kHz sine LO, `R1` = `rval` (default 1k),
/// `C1` 1 uF to ground.
fn rcpac(name: &str, waveform: &str) -> Schematic {
    Schematic::new(name)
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

fn project(label: &str, schematic: Schematic) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "simulate-trajectory-demo",
        icstudio_project::ObjectId::new(0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &schematic).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn pac_args(extra: &str) -> String {
    format!(
        "{{\"name\":\"rcpac\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
         \"inputSource\":\"V_APROBE\",\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2{extra}}}"
    )
}

#[test]
fn pac_pss_trajectory_matches_analytic_and_changes_only_the_pss_run_id() {
    let root = project("pac", rcpac("rcpac", "sine:0,1,1k,0,0"));
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "simulate", &pac_args("")),
            tool_call(2, "simulate", &pac_args(",\"pacSteps\":0")),
            tool_call(
                3,
                "simulate",
                &pac_args(",\"pacSteps\":128,\"persist\":true"),
            ),
        ],
    );
    let omitted = structured(&responses[0]);
    let zero = structured(&responses[1]);
    let pss = structured(&responses[2]);

    // HB legacy: no trajectory keys, and `pacSteps: 0` is the
    // omitted run byte-identically (same run id and pac block).
    let omitted_id = omitted
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("omitted run id");
    assert_no_trajectory_keys(omitted.get("pac").expect("pac block"), "pac omitted");
    assert_eq!(
        zero.get("runId").and_then(JsonValue::as_str),
        Some(omitted_id),
        "pacSteps 0 must reproduce the omitted run id: {zero:?}"
    );
    assert_eq!(
        zero.get("pac"),
        omitted.get("pac"),
        "pacSteps 0 pac block must be byte-identical to the omitted block"
    );

    // PSS trajectory: core trajectory keys, step-count samples,
    // a different run id, and the same analytic k = 0 carrier.
    let pac = pss.get("pac").expect("pac block");
    assert_pss_trajectory_keys(pac, 128, "pac pss");
    assert_ne!(
        pss.get("runId").and_then(JsonValue::as_str),
        Some(omitted_id),
        "pacSteps > 0 must change the run id: {pss:?}"
    );
    assert_out_analytic(pss, "pac pss");

    // Persisted PSS run: the full sideband contract (3 nodes x
    // 7 sidebands at H = 3), every value finite, k = 0 analytic.
    let run_id = pss
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun")
        .to_string();
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pac");
    assert_eq!(stored.signals().len(), 21);
    for (name, signal) in stored.signals() {
        for value in &signal.values {
            assert!(value.is_finite(), "persisted {name} = {value:e} not finite");
        }
    }
    let carrier = stored
        .signals()
        .get("out|sb+0|mag|")
        .expect("persisted k=0 out signal");
    for (value, frequency) in carrier.values.iter().zip([300.0, 1700.0]) {
        let exact = analytic_out_magnitude(frequency, 1000.0);
        assert!(
            (value - exact).abs() <= ANALYTIC_BAND,
            "persisted pss k0 {value} vs analytic {exact} at {frequency} Hz"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

/// PXF fixture (the `mcp_simulate_pxf` shape): voltage probe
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

fn pxf_args(extra: &str) -> String {
    format!(
        "{{\"name\":\"rcpxf\",\"analysis\":\"pxf\",\"period\":1e-3,\"harmonics\":3,\
         \"inputSources\":[\"V_APROBE\",\"I_IPROBE\"],\
         \"startFrequency\":300,\"stopFrequency\":1700,\"points\":2{extra}}}"
    )
}

#[test]
fn pxf_pss_trajectory_first_probe_matches_the_pac_pss_carrier() {
    let pac_root = project("pxf-pac", rcpac("rcpac", "sine:0,1,1k,0,0"));
    let pac_server = McpServer::new(pac_root.clone(), Some(pac_root.clone()));
    let pac_responses = serve(
        &pac_server,
        &[tool_call(1, "simulate", &pac_args(",\"pacSteps\":128"))],
    );
    let pac_pss = structured(&pac_responses[0]);

    let pxf_root = project("pxf", rcpxf());
    let pxf_server = McpServer::new(pxf_root.clone(), Some(pxf_root.clone()));
    let pxf_responses = serve(
        &pxf_server,
        &[
            tool_call(1, "simulate", &pxf_args("")),
            tool_call(2, "simulate", &pxf_args(",\"pxfSteps\":0")),
            tool_call(3, "simulate", &pxf_args(",\"pxfSteps\":128")),
        ],
    );
    let omitted = structured(&pxf_responses[0]);
    let zero = structured(&pxf_responses[1]);
    let pss = structured(&pxf_responses[2]);

    assert_no_trajectory_keys(omitted.get("pxf").expect("pxf block"), "pxf omitted");
    assert_eq!(
        zero.get("runId").and_then(JsonValue::as_str),
        omitted.get("runId").and_then(JsonValue::as_str),
        "pxfSteps 0 must reproduce the omitted run id: {zero:?}"
    );
    assert_eq!(zero.get("pxf"), omitted.get("pxf"));

    let pxf = pss.get("pxf").expect("pxf block");
    assert_pss_trajectory_keys(pxf, 128, "pxf pss");
    assert_ne!(
        pss.get("runId").and_then(JsonValue::as_str),
        omitted.get("runId").and_then(JsonValue::as_str),
        "pxfSteps > 0 must change the run id: {pss:?}"
    );

    // Two-probe spot check: the summary is the FIRST (voltage)
    // probe's k = 0 preview, equal to the equivalent pac PSS
    // carrier within the analytic band, and analytic itself.
    assert_out_analytic(pss, "pxf pss");
    let pac_out = signal_named(pac_pss, "out|mag|");
    let pxf_out = signal_named(pss, "out|mag|");
    for field in ["first", "last"] {
        let pac_value = pac_out
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("pac {field} in {pac_out:?}"));
        let pxf_value = pxf_out
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("pxf {field} in {pxf_out:?}"));
        assert!(
            (pxf_value - pac_value).abs() <= ANALYTIC_BAND,
            "pxf pss first-probe {field} {pxf_value} vs pac pss {pac_value}"
        );
    }
    let _ = std::fs::remove_dir_all(pac_root);
    let _ = std::fs::remove_dir_all(pxf_root);
}

#[test]
fn pulse_lo_pac_runs_only_on_the_pss_trajectory() {
    // Trapezoid LO: 0 -> 1 V, 10 us rise/fall (fall defaults to
    // rise in the 6-value form), 480 us high plateau, 1 ms
    // period. At 400 PSS steps the step is 2.5 us, so every edge
    // lands on the grid. The circuit is LTI, so the k = 0
    // carrier is the same analytic RC transfer as the sine LO.
    let root = project("pulse", rcpac("rcpac", "pulse:0,1,0,1e-5,4.8e-4,1e-3"));
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "simulate", &pac_args("")),
            tool_call(2, "simulate", &pac_args(",\"pacSteps\":0")),
            tool_call(
                3,
                "simulate",
                &pac_args(",\"pacSteps\":400,\"persist\":true"),
            ),
        ],
    );
    // HB mode (omitted and explicit 0) refuses the pulse LO by
    // name from the core HB source rules.
    for response in &responses[..2] {
        assert_eq!(error_code(response), -32001, "{response:?}");
        assert!(
            error_message(response).contains("pulse"),
            "pulse refusal must name the pulse LO: {}",
            error_message(response)
        );
    }
    let pss = structured(&responses[2]);
    let pac = pss.get("pac").expect("pac block");
    assert_pss_trajectory_keys(pac, 400, "pulse pac pss");
    assert_out_analytic(pss, "pulse pac pss");

    // Persisted: every sideband value at every sweep point is
    // finite (the LTI circuit keeps k != 0 at roundoff, asserted
    // finite rather than nonzero).
    let run_id = pss
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun")
        .to_string();
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.signals().len(), 21);
    for (name, signal) in stored.signals() {
        assert_eq!(signal.values.len(), 2, "{name}");
        for value in &signal.values {
            assert!(value.is_finite(), "persisted {name} = {value:e} not finite");
        }
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn trajectory_steps_validation_is_32602_before_the_active_project_check() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    let pac_base = |suffix: &str| {
        format!(
            "{{\"name\":\"rcpac\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
             \"startFrequency\":300,\"stopFrequency\":1700,\"points\":2{suffix}}}"
        )
    };
    let pxf_base = |suffix: &str| {
        format!(
            "{{\"name\":\"rcpxf\",\"analysis\":\"pxf\",\"period\":1e-3,\"harmonics\":3,\
             \"inputSources\":[\"V_APROBE\"],\"startFrequency\":300,\
             \"stopFrequency\":1700,\"points\":2{suffix}}}"
        )
    };
    // (arguments, expected message fragments, forbidden fragments).
    // Every invalid case is otherwise well-formed so exactly one
    // field is at fault; all are refused before the -32003 check.
    let mut cases: Vec<(String, Vec<&str>, Vec<&str>)> = Vec::new();
    for value in ["\"128\"", "-1", "1.5", "null", "true"] {
        cases.push((
            pac_base(&format!(",\"pacSteps\":{value}")),
            vec!["'pacSteps'"],
            vec![],
        ));
        cases.push((
            pxf_base(&format!(",\"pxfSteps\":{value}")),
            vec!["'pxfSteps'"],
            vec![],
        ));
    }
    // Stray steps arguments on other analyses (the `period`/
    // `harmonics` discipline: analysis-specific, never ignored).
    for (arguments, fragment) in [
        (
            "{\"name\":\"rcpac\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
             \"stopTime\":1e-3,\"pacSteps\":128}"
                .to_string(),
            "'pacSteps' is only supported for pac",
        ),
        (
            "{\"name\":\"rcpac\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
             \"stopTime\":1e-3,\"pxfSteps\":128}"
                .to_string(),
            "'pxfSteps' is only supported for pxf",
        ),
        (
            "{\"name\":\"rcpac\",\"analysis\":\"hb\",\"period\":1e-3,\
             \"harmonics\":3,\"pacSteps\":128}"
                .to_string(),
            "'pacSteps' is only supported for pac",
        ),
        (
            "{\"name\":\"rcpxf\",\"analysis\":\"hb\",\"period\":1e-3,\
             \"harmonics\":3,\"pxfSteps\":128}"
                .to_string(),
            "'pxfSteps' is only supported for pxf",
        ),
        (
            pac_base(",\"pxfSteps\":128"),
            "'pxfSteps' is only supported for pxf",
        ),
        (
            pxf_base(",\"pacSteps\":128"),
            "'pacSteps' is only supported for pac",
        ),
    ] {
        cases.push((arguments, vec![fragment], vec![]));
    }
    // Order pin: points is validated before pacSteps (pac arm
    // after points), so a missing points refuses naming points,
    // not the (also invalid) steps value.
    cases.push((
        "{\"name\":\"rcpac\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
         \"startFrequency\":300,\"stopFrequency\":1700,\"pacSteps\":-1}"
            .to_string(),
        vec!["'points'"],
        vec!["pacSteps"],
    ));
    cases.push((
        "{\"name\":\"rcpxf\",\"analysis\":\"pxf\",\"period\":1e-3,\"harmonics\":3,\
         \"inputSources\":[\"V_APROBE\"],\"startFrequency\":300,\
         \"stopFrequency\":1700,\"pxfSteps\":1.5}"
            .to_string(),
        vec!["'points'"],
        vec!["pxfSteps"],
    ));

    let mut requests: Vec<String> = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    for (index, (arguments, fragments, forbidden)) in cases.iter().enumerate() {
        requests.push(tool_call(index as u64 + 1, "simulate", arguments));
        expectations.push((-32602, fragments.clone(), forbidden.clone()));
    }
    // Well-formed steps arguments (absent-mode 0 and an in-range
    // positive count) pass shape validation and reach the
    // -32003 check; the core range caps are runtime refusals
    // (covered against a configured project below), so even an
    // out-of-range positive count passes shape here.
    for arguments in [
        pac_base(",\"pacSteps\":0"),
        pac_base(",\"pacSteps\":128"),
        pac_base(",\"pacSteps\":12"),
        pxf_base(",\"pxfSteps\":0"),
        pxf_base(",\"pxfSteps\":128"),
        pxf_base(",\"pxfSteps\":20001"),
    ] {
        requests.push(tool_call(requests.len() as u64 + 1, "simulate", &arguments));
        expectations.push((-32003, vec!["ICSTUDIO_ACTIVE_PROJECT"], vec![]));
    }
    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), expectations.len());
    for (response, (code, fragments, forbidden)) in responses.iter().zip(&expectations) {
        assert_eq!(error_code(response), *code, "{response:?}");
        for fragment in fragments {
            assert!(
                error_message(response).contains(fragment),
                "{fragment} in: {}",
                error_message(response)
            );
        }
        for fragment in forbidden {
            assert!(
                !error_message(response).contains(fragment),
                "{fragment} must not appear in: {}",
                error_message(response)
            );
        }
    }
}

#[test]
fn trajectory_core_caps_surface_as_named_runtime_errors() {
    // At H = 3 the core PSS-trajectory range is
    // [4*3+1, 20000] = [13, 20000]; MCP passes the shape through
    // and the core refusal surfaces by name as -32001 (the
    // `pac` points-cap precedent).
    let root = project("caps", rcpac("rcpac", "sine:0,1,1k,0,0"));
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let pxf_root = project("caps-pxf", rcpxf());
    let pxf_server = McpServer::new(pxf_root.clone(), Some(pxf_root.clone()));

    let pac_cases: Vec<(String, Vec<&str>)> = vec![
        (
            pac_args(",\"pacSteps\":12"),
            vec!["steps_per_period 12", "minimum 13"],
        ),
        (
            pac_args(",\"pacSteps\":20001"),
            vec!["steps_per_period 20001", "exceeds the cap 20000"],
        ),
        (
            pac_args(",\"pacSteps\":1"),
            vec!["steps_per_period 1", "minimum 13"],
        ),
    ];
    let requests: Vec<String> = pac_cases
        .iter()
        .enumerate()
        .map(|(index, (arguments, _))| tool_call(index as u64 + 1, "simulate", arguments))
        .collect();
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), pac_cases.len());
    for (response, (_, fragments)) in responses.iter().zip(&pac_cases) {
        assert_eq!(error_code(response), -32001, "{response:?}");
        for fragment in fragments {
            assert!(
                error_message(response).contains(fragment),
                "{fragment} in: {}",
                error_message(response)
            );
        }
    }

    let pxf_cases: Vec<(String, Vec<&str>)> = vec![
        (
            pxf_args(",\"pxfSteps\":12"),
            vec!["steps_per_period 12", "minimum 13"],
        ),
        (
            pxf_args(",\"pxfSteps\":20001"),
            vec!["steps_per_period 20001", "exceeds the cap 20000"],
        ),
    ];
    let requests: Vec<String> = pxf_cases
        .iter()
        .enumerate()
        .map(|(index, (arguments, _))| tool_call(index as u64 + 1, "simulate", arguments))
        .collect();
    let responses = serve(&pxf_server, &requests);
    assert_eq!(responses.len(), pxf_cases.len());
    for (response, (_, fragments)) in responses.iter().zip(&pxf_cases) {
        assert_eq!(error_code(response), -32001, "{response:?}");
        for fragment in fragments {
            assert!(
                error_message(response).contains(fragment),
                "{fragment} in: {}",
                error_message(response)
            );
        }
    }
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(pxf_root);
}

#[test]
fn simulate_tools_list_advertises_trajectory_steps_additively() {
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
    let simulate = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("simulate"))
        .expect("simulate tool");
    let schema = simulate.get("inputSchema").expect("inputSchema");
    let properties = schema.get("properties").expect("properties");
    for field in ["pacSteps", "pxfSteps"] {
        let property = properties
            .get(field)
            .unwrap_or_else(|| panic!("simulate {field} property"));
        assert_eq!(
            property.get("type").and_then(JsonValue::as_str),
            Some("integer"),
            "simulate {field}: {property:?}"
        );
    }
    // Placement: pacSteps immediately after the shared points
    // property; pxfSteps immediately after inputSources (the
    // existing simulate property grouping).
    let JsonValue::Object(object) = properties else {
        panic!("properties object: {properties:?}");
    };
    let keys: Vec<&str> = object.iter().map(|(name, _)| name).collect();
    let index_of = |key: &str| {
        keys.iter()
            .position(|name| *name == key)
            .unwrap_or_else(|| panic!("{key} in {keys:?}"))
    };
    assert_eq!(index_of("pacSteps"), index_of("points") + 1, "{keys:?}");
    assert_eq!(
        index_of("pxfSteps"),
        index_of("inputSources") + 1,
        "{keys:?}"
    );
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["analysis"], "{required:?}");
    // Annotations are unchanged by the additive schema.
    let annotations = simulate.get("annotations").expect("annotations");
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
    let description = simulate
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    for fragment in [
        "pacSteps",
        "pxfSteps",
        "PSS trajectory",
        "pulse LO only in PSS mode",
        "20000",
    ] {
        assert!(
            description.contains(fragment),
            "{fragment} in {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
