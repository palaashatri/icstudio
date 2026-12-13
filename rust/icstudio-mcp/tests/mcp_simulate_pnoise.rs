//! MCP `simulate` `pnoise` analysis: bounded periodic noise (the
//! adjoint full cross-term output density) about the HB trajectory
//! of a sine-driven resistive divider. The circuit is purely
//! resistive (LTI), so the full density collapses to the OP-noise
//! limit `4 k T (R1||R2)` at every output frequency (constant
//! resistor intensities: every `q != 0` intensity coefficient
//! vanishes, so full and diagonal densities coincide); bands are
//! derived in-test (see [`analytic_psd`]). Also covers the
//! `parameters`-override branch (the netlist branch consumes the
//! same analysis value through the shared wrapper), the
//! `outputNode` defaulting contract (absent/empty/blank selects
//! the first non-ground node, per the landed core `resolve`), the
//! PSS-trajectory step selection (`pnoiseSteps`), the
//! `-32602`-before-`-32003` validation matrix (including stray
//! `period`/`harmonics`/`pnoiseSteps` and the adaptive guard),
//! named core runtime refusals surfacing as `-32001` (the 64-point
//! cap, DC crossing, the PSS step range, an unknown output node),
//! and the additive `tools/list` schema.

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
        "icstudio-mcp-simulate-pnoise-{label}-{}-{}",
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

/// Boltzmann constant (J/K), the value the noise engine uses
/// (`icstudio_models::BOLTZMANN_CONSTANT`).
const BOLTZMANN: f64 = 1.380_649e-23;
/// Nominal engine temperature in kelvin when no
/// `temperatureCelsius` is given (`NOMINAL_TEMPERATURE_K`); the
/// PNoise core supersedes its noise-parameter temperature with the
/// HB-context temperature, which is this nominal value here.
const TEMPERATURE_K: f64 = 300.15;

/// Relative band for the analytic density assertions. Derivation:
/// the divider is LTI with constant resistor intensities, so the
/// pnoise block system decouples per sideband and the full density
/// is the closed-form OP-noise PSD; the remaining errors are the
/// `GMIN = 1e-12` S shunt in the PAC/PNoise stamps (~1e-9 relative
/// at these ~1e-3 S branch admittances, doubled in a PSD), the HB
/// trajectory solve of a linear circuit (exact at the retained
/// fundamental), and — for the summary preview only — the
/// six-significant-digit JSON rendering (~5e-7 relative). The
/// asserted `1e-4` band covers all of these with two orders of
/// margin (the `mcp_experiment_noise` precedent).
const PSD_REL_BAND: f64 = 1e-4;

fn assert_psd_close(actual: f64, expected: f64, label: &str) {
    let band = PSD_REL_BAND * expected.abs();
    assert!(
        (actual - expected).abs() <= band,
        "{label}: {actual:e} vs analytic {expected:e} (band {band:e})"
    );
}

/// Analytic one-sided output PSD (V^2/Hz) at `out` for the divider
/// with both resistors at `r` ohms: `R1`'s and `R2`'s thermal
/// noise currents (`4 k T / r` each) both drive the `R1||R2`
/// impedance at `out` (the ideal LO source is small-signal ground
/// at `lo`), uncorrelated, so
/// `S_out = (4 k T / r) * (r/2)^2 * 2 = 4 k T (r/2)`, i.e.
/// `4 k T Rth` with `Rth = R1||R2`, at every frequency.
fn analytic_psd(r: f64) -> f64 {
    4.0 * BOLTZMANN * TEMPERATURE_K * (r / 2.0)
}

/// Sine-driven resistive divider: `ZLO` is the 1 kHz sine LO,
/// `R1` (`lo` to `out`) and `R2` (`out` to ground) both take the
/// declared parameter `rval` (default `1k`). The `out` port is
/// declared first, mirroring the core fixture's registration
/// intent (the contract test below does not rely on it: it reads
/// the resolved default node back from the omitted run).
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

fn rpnoise_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "simulate-pnoise-demo",
        icstudio_project::ObjectId::new(0x6666_7777_8888_9999, 0xaaaa_bbbb_cccc_dddd),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rpnoise()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn pnoise_args(extra: &str) -> String {
    format!(
        "{{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\"harmonics\":3,\
         \"outputNode\":\"out\",\"startFrequency\":300,\"stopFrequency\":1700,\
         \"points\":2{extra}}}"
    )
}

fn signal_named<'a>(summary: &'a JsonValue, name: &str) -> &'a JsonValue {
    summary
        .get("signals")
        .and_then(JsonValue::as_array)
        .expect("signals array")
        .iter()
        .find(|signal| signal.get("name").and_then(JsonValue::as_str) == Some(name))
        .unwrap_or_else(|| panic!("signal '{name}' in {summary:?}"))
}

fn pnoise_block(body: &JsonValue) -> &JsonValue {
    body.get("pnoise").expect("pnoise counters block")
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

fn assert_density_signal(body: &JsonValue, resistance: f64, label: &str) {
    let signal = signal_named(body, "outputDensity");
    assert_eq!(
        signal.get("unit").and_then(JsonValue::as_str),
        Some("V^2/Hz")
    );
    assert_eq!(signal.get("samples").and_then(JsonValue::as_i64), Some(2));
    for field in ["first", "last"] {
        let value = signal
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {signal:?}"));
        assert_psd_close(value, analytic_psd(resistance), &format!("{label} {field}"));
    }
}

#[test]
fn pnoise_matches_analytic_divider_density_and_persists_output_density() {
    let root = rpnoise_project("e2e");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Explicit output node, persisted.
            tool_call(1, "simulate", &pnoise_args(",\"persist\":true")),
            // The parameters-override branch consumes the same
            // pnoise analysis: rval = 2k doubles the Thevenin
            // resistance and hence the analytic density.
            tool_call(
                2,
                "simulate",
                &pnoise_args(",\"parameters\":{\"rval\":\"2k\"}"),
            ),
        ],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("analysis").and_then(JsonValue::as_str),
        Some("pnoise")
    );
    let block = pnoise_block(body);
    assert_eq!(block.get("period").and_then(JsonValue::as_f64), Some(1e-3));
    assert_eq!(block.get("harmonics").and_then(JsonValue::as_i64), Some(3));
    // M = 3 * (2H + 1) samples per period at H = 3 (HB path).
    assert_eq!(
        block.get("samplesPerPeriod").and_then(JsonValue::as_i64),
        Some(21)
    );
    assert_eq!(
        block.get("outputNode").and_then(JsonValue::as_str),
        Some("out")
    );
    assert_eq!(block.get("points").and_then(JsonValue::as_i64), Some(2));
    for field in ["residualRatio", "hbResidualRatio"] {
        let ratio = block
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {block:?}"));
        assert!(ratio <= 1.0, "{field} {ratio:e} over the acceptance bound");
    }
    for field in ["tailRatio", "hbTailRatio"] {
        let ratio = block
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {block:?}"));
        assert!(
            ratio.is_finite() && ratio >= 0.0,
            "{field} {ratio:e} not finite/non-negative"
        );
    }
    // Both divider resistors are included thermal sources; no
    // excluded class is present in this circuit.
    assert_eq!(
        block.get("includedSourceCount").and_then(JsonValue::as_i64),
        Some(2)
    );
    assert_eq!(
        block.get("excludedSourceCount").and_then(JsonValue::as_i64),
        Some(0)
    );
    let included: Vec<&str> = block
        .get("includedSourceClasses")
        .and_then(JsonValue::as_array)
        .expect("includedSourceClasses array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(included, ["resistor thermal"]);
    let excluded: Vec<&str> = block
        .get("excludedSourceClasses")
        .and_then(JsonValue::as_array)
        .expect("excludedSourceClasses array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert!(excluded.is_empty(), "{excluded:?}");
    // Constant intensities: full == diagonal, so the cross-term
    // fraction vanishes (roundoff level only).
    let cross = block
        .get("crossTermMaxFraction")
        .and_then(JsonValue::as_f64)
        .expect("crossTermMaxFraction");
    assert!(
        cross.abs() <= 1e-6,
        "crossTermMaxFraction {cross:e} must vanish for constant intensities"
    );
    // Log-trapezoidal integral of the constant analytic density
    // over 300..1700 Hz (the core `integrate` formula at 2 points).
    let density = analytic_psd(1000.0);
    let expected_integral = 0.5 * (density * 300.0 + density * 1700.0) * (1700.0_f64 / 300.0).ln();
    let integrated = block
        .get("integratedOutputVariance")
        .and_then(JsonValue::as_f64)
        .expect("integratedOutputVariance");
    assert_psd_close(integrated, expected_integral, "integratedOutputVariance");
    assert_no_trajectory_keys(block, "pnoise HB");
    // Summary sweep: the single full-mode outputDensity preview.
    assert_density_signal(body, 1000.0, "summary outputDensity");

    // Persisted: the same single `outputDensity` signal (V^2/Hz)
    // over the output-frequency axis, analysis `pnoise`.
    let run_id = body
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun")
        .to_string();
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pnoise");
    assert_eq!(stored.signals().len(), 1);
    let signal = stored
        .signals()
        .get("outputDensity")
        .expect("persisted outputDensity signal");
    assert_eq!(signal.unit, "V^2/Hz");
    assert_eq!(signal.axis, vec![300.0, 1700.0]);
    assert_eq!(signal.values.len(), 2);
    for value in &signal.values {
        assert_psd_close(*value, analytic_psd(1000.0), "persisted outputDensity");
    }

    // Parameters branch: rval = 2k gives the 2k analytic density
    // (Rth = 1k) in the summary preview.
    let overridden = structured(&responses[1]);
    assert_eq!(
        pnoise_block(overridden)
            .get("outputNode")
            .and_then(JsonValue::as_str),
        Some("out")
    );
    assert_density_signal(overridden, 2000.0, "parameters outputDensity");

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pnoise_output_node_contract_omitted_empty_and_blank_match_the_default() {
    let root = rpnoise_project("nodes");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // Stage 1: the omitted-node run reports the resolved default
    // node in its block; the contract is pinned by round-tripping
    // that name back explicitly.
    let omitted_args = pnoise_args("").replace("\"outputNode\":\"out\",", "");
    let first = serve(&server, &[tool_call(1, "simulate", &omitted_args)]);
    let omitted = structured(&first[0]);
    let default_node = pnoise_block(omitted)
        .get("outputNode")
        .and_then(JsonValue::as_str)
        .expect("resolved default output node")
        .to_string();
    let omitted_id = omitted
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("omitted run id")
        .to_string();

    let explicit_default = pnoise_args("").replace("\"out\"", &format!("\"{default_node}\""));
    let empty = pnoise_args("").replace("\"outputNode\":\"out\"", "\"outputNode\":\"\"");
    let blank = pnoise_args("").replace("\"outputNode\":\"out\"", "\"outputNode\":\"   \"");
    let responses = serve(
        &server,
        &[
            tool_call(2, "simulate", &explicit_default),
            tool_call(3, "simulate", &empty),
            tool_call(4, "simulate", &blank),
            // The explicit analytic node works and reports itself.
            tool_call(5, "simulate", &pnoise_args("")),
        ],
    );
    for (index, label) in [
        (0, "explicit default node"),
        (1, "empty outputNode"),
        (2, "blank outputNode"),
    ] {
        let body = structured(&responses[index]);
        assert_eq!(
            body.get("runId").and_then(JsonValue::as_str),
            Some(omitted_id.as_str()),
            "{label} must fold the omitted run id: {body:?}"
        );
        assert_eq!(
            pnoise_block(body),
            pnoise_block(omitted),
            "{label} block must equal the omitted block: {body:?}"
        );
    }
    let explicit_out = structured(&responses[3]);
    assert_eq!(
        pnoise_block(explicit_out)
            .get("outputNode")
            .and_then(JsonValue::as_str),
        Some("out")
    );
    assert_density_signal(explicit_out, 1000.0, "explicit out outputDensity");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pnoise_pss_trajectory_steps_zero_is_omitted_and_positive_is_pss() {
    let root = rpnoise_project("trajectory");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "simulate", &pnoise_args("")),
            tool_call(2, "simulate", &pnoise_args(",\"pnoiseSteps\":0")),
            tool_call(3, "simulate", &pnoise_args(",\"pnoiseSteps\":128")),
        ],
    );
    let omitted = structured(&responses[0]);
    let zero = structured(&responses[1]);
    let pss = structured(&responses[2]);

    // HB legacy: no trajectory keys, and `pnoiseSteps: 0` is the
    // omitted run byte-identically (same run id and pnoise block).
    let omitted_id = omitted
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("omitted run id");
    assert_no_trajectory_keys(pnoise_block(omitted), "pnoise omitted");
    assert_eq!(
        zero.get("runId").and_then(JsonValue::as_str),
        Some(omitted_id),
        "pnoiseSteps 0 must reproduce the omitted run id: {zero:?}"
    );
    assert_eq!(
        pnoise_block(zero),
        pnoise_block(omitted),
        "pnoiseSteps 0 block must be byte-identical to the omitted block"
    );

    // PSS trajectory: core trajectory keys, step-count samples, a
    // different run id, and the same analytic density (the circuit
    // is LTI, so the trajectory mode does not move the density).
    let block = pnoise_block(pss);
    assert_eq!(
        block.get("trajectory").and_then(JsonValue::as_str),
        Some("pss"),
        "{block:?}"
    );
    assert_eq!(
        block.get("trajectorySteps").and_then(JsonValue::as_i64),
        Some(128),
        "{block:?}"
    );
    assert!(
        block
            .get("trajectoryPhaseTime")
            .and_then(JsonValue::as_f64)
            .is_some(),
        "trajectoryPhaseTime in {block:?}"
    );
    let evaluations = block
        .get("pssPeriodEvaluations")
        .and_then(JsonValue::as_i64)
        .unwrap_or_else(|| panic!("pssPeriodEvaluations in {block:?}"));
    assert!(evaluations >= 1, "period evaluations {evaluations}");
    assert_eq!(
        block.get("samplesPerPeriod").and_then(JsonValue::as_i64),
        Some(128),
        "{block:?}"
    );
    assert_ne!(
        pss.get("runId").and_then(JsonValue::as_str),
        Some(omitted_id),
        "pnoiseSteps > 0 must change the run id: {pss:?}"
    );
    assert_density_signal(pss, 1000.0, "pss outputDensity");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pnoise_validation_is_32602_before_the_active_project_check() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    let base = |suffix: &str| {
        format!(
            "{{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\"harmonics\":3,\
             \"outputNode\":\"out\",\"startFrequency\":300,\"stopFrequency\":1700,\
             \"points\":2{suffix}}}"
        )
    };
    let with = |old: &str, new: &str, suffix: &str| base(suffix).replace(old, new);
    let node = |value: &str| with("\"outputNode\":\"out\"", value, "");
    // (arguments, expected message fragments, forbidden fragments).
    // Every invalid case is otherwise well-formed so exactly one
    // field is at fault; all are refused before the -32003 check.
    let cases: Vec<(String, Vec<&str>, Vec<&str>)> = vec![
        (with(",\"period\":1e-3", "", ""), vec!["'period'"], vec![]),
        (
            with("\"period\":1e-3", "\"period\":0", ""),
            vec!["'period'"],
            vec![],
        ),
        (
            with("\"period\":1e-3", "\"period\":-1e-3", ""),
            vec!["'period'"],
            vec![],
        ),
        (
            with("\"period\":1e-3", "\"period\":\"1ms\"", ""),
            vec!["'period'"],
            vec![],
        ),
        (
            with("\"period\":1e-3", "\"period\":null", ""),
            vec!["'period'"],
            vec![],
        ),
        (
            with("\"period\":1e-3", "\"period\":1e999", ""),
            vec!["'period'"],
            vec![],
        ),
        (
            with(",\"harmonics\":3", "", ""),
            vec!["'harmonics'"],
            vec![],
        ),
        (
            with("\"harmonics\":3", "\"harmonics\":0", ""),
            vec!["'harmonics'", "between 1 and 10"],
            vec![],
        ),
        (
            with("\"harmonics\":3", "\"harmonics\":11", ""),
            vec!["'harmonics'", "between 1 and 10"],
            vec![],
        ),
        (
            with("\"harmonics\":3", "\"harmonics\":1.5", ""),
            vec!["'harmonics'", "must be an integer between 1 and 10"],
            vec![],
        ),
        (
            with("\"harmonics\":3", "\"harmonics\":\"5\"", ""),
            vec!["'harmonics'", "must be an integer between 1 and 10"],
            vec![],
        ),
        (
            with("\"harmonics\":3", "\"harmonics\":null", ""),
            vec!["'harmonics'", "must be an integer between 1 and 10"],
            vec![],
        ),
        // outputNode: optional (absent/empty/blank selects the
        // first non-ground node in the core), but a present
        // wrong-typed value is refused naming the field.
        (
            node("\"outputNode\":42"),
            vec!["'outputNode'", "not a string"],
            vec![],
        ),
        (node("\"outputNode\":null"), vec!["'outputNode'"], vec![]),
        (node("\"outputNode\":true"), vec!["'outputNode'"], vec![]),
        (
            node("\"outputNode\":[\"out\"]"),
            vec!["'outputNode'"],
            vec![],
        ),
        (
            with(",\"startFrequency\":300", "", ""),
            vec!["'startFrequency'"],
            vec![],
        ),
        (
            with("\"startFrequency\":300", "\"startFrequency\":0", ""),
            vec!["'startFrequency'"],
            vec![],
        ),
        (
            with("\"startFrequency\":300", "\"startFrequency\":-300", ""),
            vec!["'startFrequency'"],
            vec![],
        ),
        (
            with("\"startFrequency\":300", "\"startFrequency\":\"300\"", ""),
            vec!["'startFrequency'"],
            vec![],
        ),
        (
            with("\"startFrequency\":300", "\"startFrequency\":1e999", ""),
            vec!["'startFrequency'"],
            vec![],
        ),
        (
            with(",\"stopFrequency\":1700", "", ""),
            vec!["'stopFrequency'"],
            vec![],
        ),
        (
            with("\"stopFrequency\":1700", "\"stopFrequency\":0", ""),
            vec!["'stopFrequency'"],
            vec![],
        ),
        (
            with("\"stopFrequency\":1700", "\"stopFrequency\":-1700", ""),
            vec!["'stopFrequency'"],
            vec![],
        ),
        (
            with("\"stopFrequency\":1700", "\"stopFrequency\":1e999", ""),
            vec!["'stopFrequency'"],
            vec![],
        ),
        (with(",\"points\":2", "", ""), vec!["'points'"], vec![]),
        (
            with("\"points\":2", "\"points\":-1", ""),
            vec!["'points'"],
            vec![],
        ),
        // The ac-arm points parser wording for a non-integer:
        // refused -32602 (the generic integer message, as for ac).
        (
            with("\"points\":2", "\"points\":1.5", ""),
            vec!["not an integer"],
            vec![],
        ),
        (
            with("\"points\":2", "\"points\":\"2\"", ""),
            vec!["not an integer"],
            vec![],
        ),
        (
            base(",\"pnoiseSteps\":\"128\""),
            vec!["'pnoiseSteps'"],
            vec![],
        ),
        (base(",\"pnoiseSteps\":-1"), vec!["'pnoiseSteps'"], vec![]),
        (base(",\"pnoiseSteps\":1.5"), vec!["'pnoiseSteps'"], vec![]),
        (base(",\"pnoiseSteps\":null"), vec!["'pnoiseSteps'"], vec![]),
        (base(",\"pnoiseSteps\":true"), vec!["'pnoiseSteps'"], vec![]),
        (
            base(",\"adaptive\":true"),
            vec!["adaptive is only supported for tran"],
            vec![],
        ),
        // Stray pnoise-family arguments on other analyses. The
        // period/harmonics messages keep their legacy prefix
        // (pac/pxf tests pin it) and now also name pnoise.
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
             \"stopTime\":1e-3,\"period\":1e-3}"
                .to_string(),
            vec![
                "'period' is only supported for pss, pss-auto, hb, pac, and pxf",
                "pnoise",
            ],
            vec![],
        ),
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
             \"stopTime\":1e-3,\"harmonics\":3}"
                .to_string(),
            vec![
                "'harmonics' is only supported for hb, pac, and pxf",
                "pnoise",
            ],
            vec![],
        ),
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
             \"stopTime\":1e-3,\"pnoiseSteps\":128}"
                .to_string(),
            vec!["'pnoiseSteps' is only supported for pnoise"],
            vec![],
        ),
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
             \"startFrequency\":300,\"stopFrequency\":1700,\"points\":2,\"pnoiseSteps\":128}"
                .to_string(),
            vec!["'pnoiseSteps' is only supported for pnoise"],
            vec![],
        ),
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"hb\",\"period\":1e-3,\
             \"harmonics\":3,\"pnoiseSteps\":128}"
                .to_string(),
            vec!["'pnoiseSteps' is only supported for pnoise"],
            vec![],
        ),
        (
            base(",\"pacSteps\":128"),
            vec!["'pacSteps' is only supported for pac"],
            vec![],
        ),
        (
            base(",\"pxfSteps\":128"),
            vec!["'pxfSteps' is only supported for pxf"],
            vec![],
        ),
        // Order pins: period before harmonics; harmonics before
        // outputNode; outputNode before startFrequency;
        // startFrequency before stopFrequency; points before
        // pnoiseSteps.
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"startFrequency\":300,\
             \"stopFrequency\":1700,\"points\":2}"
                .to_string(),
            vec!["missing JSON number field 'period'"],
            vec!["harmonics"],
        ),
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\
             \"outputNode\":42,\"startFrequency\":300,\"stopFrequency\":1700,\"points\":2}"
                .to_string(),
            vec!["'harmonics'"],
            vec!["outputNode"],
        ),
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\"harmonics\":3,\
             \"outputNode\":42,\"stopFrequency\":1700,\"points\":2}"
                .to_string(),
            vec!["'outputNode'"],
            vec!["startFrequency"],
        ),
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\"harmonics\":3,\
             \"outputNode\":\"out\",\"stopFrequency\":1700,\"points\":2}"
                .to_string(),
            vec!["missing JSON number field 'startFrequency'"],
            vec!["stopFrequency"],
        ),
        (
            "{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\"harmonics\":3,\
             \"outputNode\":\"out\",\"startFrequency\":300,\"stopFrequency\":1700,\
             \"pnoiseSteps\":-1}"
                .to_string(),
            vec!["'points'"],
            vec!["pnoiseSteps"],
        ),
    ];
    let mut requests: Vec<String> = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    for (index, (arguments, fragments, forbidden)) in cases.iter().enumerate() {
        requests.push(tool_call(index as u64 + 1, "simulate", arguments));
        expectations.push((-32602, fragments.clone(), forbidden.clone()));
    }
    // Well-formed pnoise passes argument validation and reaches
    // the -32003 check. That includes the outputNode default
    // forms (absent/empty/blank), shape-valid step counts (the
    // core range caps are runtime refusals), and a 65-point sweep
    // (the core 64-cap is a runtime refusal, by design).
    for arguments in [
        base(""),
        base(",\"pnoiseSteps\":0"),
        base(",\"pnoiseSteps\":128"),
        base(",\"pnoiseSteps\":12"),
        base(",\"pnoiseSteps\":20001"),
        base("").replace("\"outputNode\":\"out\",", ""),
        node("\"outputNode\":\"\""),
        node("\"outputNode\":\"   \""),
        with("\"points\":2", "\"points\":65", ""),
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
fn pnoise_core_refusals_surface_as_named_runtime_errors() {
    let root = rpnoise_project("core-refusals");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let dc_crossing = "{\"name\":\"rpnoise\",\"analysis\":\"pnoise\",\"period\":1e-3,\
                      \"harmonics\":3,\"outputNode\":\"out\",\"startFrequency\":1000,\
                      \"stopFrequency\":1000,\"points\":1}"
        .to_string();
    let cases: Vec<(String, Vec<&str>)> = vec![
        (
            pnoise_args("").replace("\"outputNode\":\"out\"", "\"outputNode\":\"NOPE\""),
            vec!["unknown output node 'NOPE'"],
        ),
        (
            pnoise_args("").replace("\"points\":2", "\"points\":65"),
            vec!["output point count 65", "cap 64"],
        ),
        (dc_crossing, vec!["PNoise input frequency", "crosses DC"]),
        (
            pnoise_args(",\"pnoiseSteps\":1"),
            vec!["steps_per_period 1", "minimum 13"],
        ),
        (
            pnoise_args(",\"pnoiseSteps\":12"),
            vec!["steps_per_period 12", "minimum 13"],
        ),
        (
            pnoise_args(",\"pnoiseSteps\":20001"),
            vec!["steps_per_period 20001", "exceeds the cap 20000"],
        ),
    ];
    let mut requests: Vec<String> = Vec::new();
    for (index, (arguments, _)) in cases.iter().enumerate() {
        requests.push(tool_call(index as u64 + 1, "simulate", arguments));
    }
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), cases.len());
    for (response, (_, fragments)) in responses.iter().zip(&cases) {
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
}

#[test]
fn simulate_tools_list_advertises_pnoise_additively() {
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
    let analyses: Vec<&str> = properties
        .get("analysis")
        .expect("analysis property")
        .get("enum")
        .expect("analysis enum")
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    // Appended after pxf in the existing enum sequence.
    assert_eq!(
        analyses,
        [
            "op", "dc", "tran", "pss", "pss-auto", "hb", "pac", "pxf", "pnoise", "ac", "noise"
        ]
    );
    for (field, ty) in [
        ("period", "number"),
        ("harmonics", "integer"),
        ("outputNode", "string"),
        ("startFrequency", "number"),
        ("stopFrequency", "number"),
        ("points", "integer"),
        ("pnoiseSteps", "integer"),
    ] {
        let property = properties
            .get(field)
            .unwrap_or_else(|| panic!("simulate {field} property"));
        assert_eq!(
            property.get("type").and_then(JsonValue::as_str),
            Some(ty),
            "simulate {field}: {property:?}"
        );
    }
    // The shared properties now name pnoise in their descriptions.
    for field in [
        "period",
        "harmonics",
        "outputNode",
        "startFrequency",
        "stopFrequency",
        "points",
    ] {
        let description = properties
            .get(field)
            .and_then(|property| property.get("description"))
            .and_then(JsonValue::as_str)
            .unwrap_or_else(|| panic!("simulate {field} description"));
        assert!(
            description.contains("pnoise"),
            "simulate {field} description must name pnoise: {description}"
        );
    }
    // Placement: pnoiseSteps immediately after pxfSteps (the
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
    assert_eq!(
        index_of("pnoiseSteps"),
        index_of("pxfSteps") + 1,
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
    // Annotations are unchanged by the additive pnoise schema.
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
        "pnoise is bounded periodic noise",
        "pnoiseSteps",
        "adjoint",
        "full cross-term",
        "flicker",
        "diode",
        "PSS-trajectory experiments via pnoiseSteps",
    ] {
        assert!(
            description.contains(fragment),
            "{fragment} in {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
