//! MCP `experiment.*` PNoise measure mode: the optional
//! `pnoisePeriod`/`pnoiseHarmonics`/`pnoiseFreq` group (all three
//! required together; mutually exclusive with either PSS pair,
//! with the HB pair, with the DC quad, with the Tran pair, with
//! `acFreq`, with `noiseFreq`, with the PAC group, and with the
//! PXF group) switches every measure/persist evaluation to a
//! periodic-noise (PNoise) analysis about the HB trajectory and
//! measures the periodic noise density `sqrt(PSD)` in V/sqrt(Hz)
//! at the measure node at `pnoiseFreq`, on the analytic
//! resistive-divider fixture. Covers the analytic corners
//! density (including the persisted `pnoise` manifest and the
//! history descriptor, plus the absent-argument legacy
//! descriptor), Monte Carlo/yield spot shifts versus the
//! operating point, an optimize run converging to a finite
//! objective, the sensitivity gradient sign/magnitude, the
//! invalid/mutual-exclusion/grouping `-32602`-before-`-32003`
//! validation matrix (including the validator-mirrored
//! DC-crossing pure-value refusal), saved-PNoise synthesis
//! equality with a direct call plus mixed saved refusals, and
//! the additive TOOLS schemas.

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
        "icstudio-mcp-experiment-pnoise-{label}-{}-{}",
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

/// Boltzmann constant (J/K), the value the noise engine uses
/// (`icstudio_models::BOLTZMANN_CONSTANT`).
const BOLTZMANN: f64 = 1.380_649e-23;
/// Nominal engine temperature in kelvin when no
/// `temperatureCelsius` is given (`NOMINAL_TEMPERATURE_K`); the
/// PNoise core supersedes its noise-parameter temperature with
/// the HB-context temperature, which is this nominal value here.
const TEMPERATURE_K: f64 = 300.15;

/// The single PNoise output frequency of the analytic runs below
/// (Hz): clear of every DC crossing for `pnoisePeriod = 1e-3`
/// (`f0 = 1000` Hz, crossings at multiples of 1000 Hz).
const PNOISE_FREQ: f64 = 300.0;

/// Analytic one-sided output PSD (V^2/Hz) at `out` for the
/// divider with both resistors at `r` ohms: `R1`'s and `R2`'s
/// thermal noise currents (`4 k T / r` each) both drive the
/// `R1||R2` impedance at `out` (the ideal LO source is
/// small-signal ground at `lo`), uncorrelated, so
/// `S_out = 4 k T (r/2) = 4 k T Rth` with `Rth = R1||R2`, at
/// every frequency (the `mcp_simulate_pnoise` derivation).
fn analytic_psd(r: f64) -> f64 {
    4.0 * BOLTZMANN * TEMPERATURE_K * (r / 2.0)
}

/// The exact measure value: the landed helper's density is
/// `sqrt(psd)` in V/sqrt(Hz) of the stored `outputDensity` PSD
/// in V^2/Hz (`icstudio_spice::pnoise_node_density`).
fn analytic_density(r: f64) -> f64 {
    analytic_psd(r).sqrt()
}

/// Relative band for the analytic density assertions (the
/// `mcp_simulate_pnoise` derivation: the LTI divider's full
/// density collapses to the closed-form OP-noise PSD; the
/// remaining errors are the GMIN shunt and the
/// six-significant-digit rendering).
const PNOISE_REL_BAND: f64 = 1e-4;

fn rel_close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= PNOISE_REL_BAND * expected.abs()
}

/// The three required PNoise arguments, as a JSON fragment body
/// (no leading comma).
const PNOISE3: &str = "\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\"pnoiseFreq\":300";

/// The PNoise argument fragment with the given value texts.
fn pnoise_fragment(period: &str, harmonics: &str, freq: &str) -> String {
    format!("\"pnoisePeriod\":{period},\"pnoiseHarmonics\":{harmonics},\"pnoiseFreq\":{freq}")
}

/// The five required PAC arguments (no input source), as a JSON
/// fragment body (no leading comma); used only for the
/// PNoise/PAC mutual-exclusion cases.
const PAC5: &str = "\"pacPeriod\":1e-3,\"pacHarmonics\":3,\
    \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2";

/// The six required PXF arguments, as a JSON fragment body (no
/// leading comma); used only for the PNoise/PXF cases.
const PXF6: &str = "\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\
    \"pxfInputSources\":[\"APROBE\"],\
    \"pxfStartFrequency\":300,\"pxfStopFrequency\":1700,\"pxfPoints\":2";

/// Sine-driven resistive divider: `ZLO` is the 1 kHz sine LO
/// (period 1e-3, matching `pnoisePeriod`), `R1` (`lo` to `out`)
/// and `R2` (`out` to ground) both take the declared parameter
/// `rval` (default `1k`). The `mcp_simulate_pnoise` fixture.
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
        "experiment-pnoise-demo",
        icstudio_project::ObjectId::new(0x7777_8888_9999_aaaa, 0xbbbb_cccc_dddd_eeee),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rpnoise()).unwrap();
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

#[test]
fn corners_pnoise_density_matches_divider_and_persists_pnoise_manifest() {
    let root = rpnoise_project("corners");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // PNoise corners first (its history entry is entries[0] below).
            tool_call(
                1,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                     \"measure\":\"out\",{PNOISE3},\"persist\":true}}"
                ),
            ),
            // The same sweep at the operating point measures 0: the
            // LO source carries no DC component.
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                 \"measure\":\"out\"}",
            ),
            tool_call(
                3,
                "experiment.history",
                "{\"schematic\":\"rpnoise\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let body = structured(&responses[0]);
    let values = corner_values(body);
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = analytic_density(r);
        assert!(
            rel_close(*value, exact),
            "r={r} periodic noise density {value} vs analytic sqrt(4kT*Rth) {exact} \
             at {PNOISE_FREQ} Hz"
        );
    }
    // Persisted runs are PNoise runs: the manifest analysis is
    // `pnoise` and the single persisted `outputDensity` signal
    // (V^2/Hz) over the one-point axis carries the analytic PSD.
    let run_ids = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(run_ids.len(), 2);
    for (index, run_id) in run_ids.iter().enumerate() {
        let r = [1000.0, 2000.0][index];
        let run_id = run_id.as_str().expect("persisted run id");
        let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
            .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
        assert_eq!(stored.manifest().run_id, run_id);
        assert_eq!(stored.manifest().analysis, "pnoise");
        assert_eq!(stored.signals().len(), 1);
        let carrier = stored.signals().get("outputDensity").unwrap_or_else(|| {
            panic!(
                "persisted outputDensity signal: {:?}",
                stored.signals().keys().collect::<Vec<_>>()
            )
        });
        assert_eq!(
            carrier.unit, "V^2/Hz",
            "persisted density unit: {carrier:?}"
        );
        assert_eq!(carrier.axis, vec![PNOISE_FREQ]);
        assert_eq!(carrier.values.len(), 1);
        let exact_psd = analytic_psd(r);
        assert!(
            rel_close(carrier.values[0], exact_psd),
            "persisted PSD {} vs analytic {exact_psd} at {PNOISE_FREQ} Hz (r={r})",
            carrier.values[0]
        );
    }
    // The operating-point sweep measures 0 at both corners.
    let op_values = corner_values(structured(&responses[1]));
    for op in &op_values {
        assert!(op.abs() <= 1e-12, "operating-point value {op} vs 0");
    }
    // History descriptors: the PNoise group appends LAST, in
    // pnoisePeriod/pnoiseHarmonics/pnoiseFreq order, and the
    // absent-argument call hashes the legacy descriptor
    // byte-identically.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rpnoise",
        "rval",
        &["1k".to_string(), "2k".to_string()],
        "out",
    );
    let num = icstudio_project::experiment_history_number;
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"pnoisePeriod\":{},\"pnoiseHarmonics\":3,\"pnoiseFreq\":{}}}",
        num(1e-3),
        num(PNOISE_FREQ)
    ));
    let expected_hash = icstudio_project::experiment_history_input_hash(&expected);
    let entries = structured(&responses[2])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(expected_hash.as_str()),
        "pnoise-extended descriptor: {expected}"
    );
    assert_eq!(
        entries[1].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&legacy).as_str()),
        "absent PNoise group must keep the legacy descriptor: {legacy}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_and_yield_pnoise_spot_shift_vs_operating_point() {
    let root = rpnoise_project("mc-yield");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let exact = analytic_density(1000.0);
    let mc_args = |pnoise: bool| {
        let suffix = if pnoise {
            format!(",{PNOISE3}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}]{suffix}}}"
        )
    };
    let yield_args = |pnoise: bool| {
        let suffix = if pnoise {
            format!(",{PNOISE3}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"seed\":7,\"samples\":4,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}],\
             \"spec\":{{\"low\":{},\"high\":{}}}{suffix}}}",
            exact * 0.95,
            exact * 1.05
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.montecarlo", &mc_args(true)),
            tool_call(2, "experiment.montecarlo", &mc_args(false)),
            tool_call(3, "experiment.yield", &yield_args(true)),
            tool_call(4, "experiment.yield", &yield_args(false)),
        ],
    );
    // Every PNoise sample lands within a few percent of the
    // analytic density at rval ~= 1000 (stddev 10 ohms moves it
    // by ~0.5%); the operating-point samples measure 0.
    let pnoise_samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(pnoise_samples.len(), 3);
    for sample in pnoise_samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - exact).abs() <= 0.05 * exact,
            "pnoise sample {value} vs analytic {exact}"
        );
    }
    let op_samples = structured(&responses[1])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    let op_first = op_samples[0]
        .get("value")
        .and_then(JsonValue::as_f64)
        .expect("op sample value");
    assert!(op_first.abs() <= 0.05 * exact, "op sample {op_first}");
    // The spec window brackets the PNoise density but not the
    // operating point, so PNoise yield is 1 and the legacy
    // yield is 0.
    let pnoise_yield = structured(&responses[2]);
    assert_eq!(
        pnoise_yield.get("passing").and_then(JsonValue::as_i64),
        Some(4)
    );
    assert_eq!(
        pnoise_yield.get("yield").and_then(JsonValue::as_f64),
        Some(1.0),
        "{pnoise_yield:?}"
    );
    assert_eq!(
        pnoise_yield
            .get("failedMeasures")
            .and_then(JsonValue::as_i64),
        Some(0)
    );
    let op_yield = structured(&responses[3]);
    assert_eq!(op_yield.get("passing").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(
        op_yield.get("yield").and_then(JsonValue::as_f64),
        Some(0.0),
        "{op_yield:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_and_sensitivity_pnoise() {
    let root = rpnoise_project("opt-sens");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // The density at rval=2000 is the optimize target; the start
    // is rval=1000. The density increases monotonically in rval
    // (sqrt(r)), so the search moves toward 2000.
    let target = analytic_density(2000.0);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"target\":{target},\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     {PNOISE3},\"maxIterations\":250,\"tolerance\":1e-12}}"
                ),
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"parameters\":[\"rval\"],{PNOISE3}}}"
                ),
            ),
        ],
    );
    let body = structured(&responses[0]);
    let objective = body
        .get("objective")
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("finite objective: {body:?}"));
    assert!(objective.is_finite(), "objective {objective}: {body:?}");
    let start_residual = analytic_density(1000.0) - target;
    let start_objective = start_residual * start_residual;
    assert!(
        objective <= start_objective * 1.0001,
        "objective {objective} must not exceed the start objective {start_objective}: {body:?}"
    );
    let best = body
        .get("parameters")
        .and_then(|parameters| parameters.get("rval"))
        .and_then(JsonValue::as_f64)
        .expect("best rval");
    assert!(
        (500.0..=3000.0).contains(&best),
        "best rval {best} inside the search box"
    );

    // Sensitivity at the nominal 1k: the density rises with rval
    // (sqrt(4 k T r / 2)), so the gradient is positive, with
    // relative sensitivity 1/2. The expected gradient is the
    // central finite difference of the in-test closed-form
    // density at the engine's own perturbation (`h = stepScale *
    // 1e-6 * (1 + |x|)` with stepScale 1).
    let body = structured(&responses[1]);
    let nominal = body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("nominal output: {body:?}"));
    let exact = analytic_density(1000.0);
    assert!(
        rel_close(nominal, exact),
        "nominal {nominal} vs analytic {exact}"
    );
    let entries = body
        .get("sensitivities")
        .and_then(JsonValue::as_array)
        .expect("sensitivities array");
    assert_eq!(entries.len(), 1, "{body:?}");
    let entry = &entries[0];
    assert_eq!(
        entry.get("parameter").and_then(JsonValue::as_str),
        Some("rval")
    );
    let gradient = entry
        .get("gradient")
        .and_then(JsonValue::as_f64)
        .expect("entry gradient");
    let h_fd = 1e-6 * (1.0 + 1000.0f64);
    let exact_gradient =
        (analytic_density(1000.0 + h_fd) - analytic_density(1000.0 - h_fd)) / (2.0 * h_fd);
    assert!(gradient > 0.0, "gradient sign: {gradient}");
    assert!(
        exact_gradient > 0.0,
        "analytic gradient sign: {exact_gradient}"
    );
    let ratio = gradient / exact_gradient;
    assert!(
        (0.8..=1.2).contains(&ratio),
        "gradient {gradient} vs analytic {exact_gradient} (ratio {ratio}; body: {body:?})"
    );
    let value = entry
        .get("value")
        .and_then(JsonValue::as_f64)
        .expect("entry value");
    let exact_relative = exact_gradient * 1000.0 / exact;
    assert!(
        (value - exact_relative).abs() <= 0.2 * exact_relative.abs(),
        "relative sensitivity {value} vs analytic {exact_relative} (body: {body:?})"
    );
    assert_eq!(entry.get("nonFinite"), Some(&JsonValue::Bool(false)));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pnoise_validation_is_32602_before_the_active_project_check_on_all_kinds() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    // Otherwise-valid argument objects per kind (the suffix is
    // appended before the closing brace).
    let bases: [(&str, &str); 5] = [
        (
            "experiment.corners",
            "{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"",
        ),
        (
            "experiment.montecarlo",
            "{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}]",
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}],\
             \"spec\":{\"low\":0.2,\"high\":0.6}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"target\":0.25,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"rpnoise\",\"measure\":\"out\",\"parameters\":[\"rval\"]",
        ),
    ];
    let pnoise_with = |period: &str, harmonics: &str, freq: &str| {
        format!(",\"pnoisePeriod\":{period},\"pnoiseHarmonics\":{harmonics},\"pnoiseFreq\":{freq}")
    };
    let full = pnoise_with("1e-3", "3", "300");
    // (suffix, expected -32602 message fragments, forbidden fragments):
    // the mutual exclusions vs every prior mode (driven wording
    // first, mutual before grouping and values), the three-key
    // grouping (first present requires first missing), every
    // value refusal (wrong-typed including null, non-finite,
    // non-positive, non-integer, out of range, and the mirrored
    // DC-crossing rejection after the values), and the precedence
    // pins (an invalid driven / PXF value beats the PNoise mutual,
    // the PNoise mutual beats an invalid PNoise value, the
    // grouping beats the PNoise values, the period beats the
    // harmonics, the harmonics beat the frequency).
    let mut cases: Vec<(String, Vec<&str>, Vec<&str>)> = vec![
        (
            format!(",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6{full}"),
            vec!["'pssPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11{full}"),
            vec!["'pssAutoPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"hbPeriod\":1e-3,\"hbHarmonics\":3{full}"),
            vec!["'hbPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5{full}"),
            vec!["'dcSource'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"tranStop\":2e-4,\"tranStep\":1e-6{full}"),
            vec!["'tranStop'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"acFreq\":300{full}"),
            vec!["'acFreq'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"noiseFreq\":300{full}"),
            vec!["'noiseFreq'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",{PAC5}{full}"),
            vec!["'pacPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",{PXF6}{full}"),
            vec!["'pxfPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            // A single PNoise key still counts as PNoise presence
            // for the mutual exclusions (before the grouping).
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"pnoisePeriod\":1e-3".to_string(),
            vec!["'pssPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",{PAC5},\"pnoiseFreq\":300"),
            vec!["'pacPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",{PXF6},\"pnoiseFreq\":300"),
            vec!["'pxfPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            // Grouping: first present requires first missing (each
            // of the three keys missing in turn).
            ",\"pnoiseHarmonics\":3,\"pnoiseFreq\":300".to_string(),
            vec!["'pnoiseHarmonics' requires 'pnoisePeriod'"],
            vec![],
        ),
        (
            ",\"pnoisePeriod\":1e-3,\"pnoiseFreq\":300".to_string(),
            vec!["'pnoisePeriod' requires 'pnoiseHarmonics'"],
            vec![],
        ),
        (
            ",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3".to_string(),
            vec!["'pnoisePeriod' requires 'pnoiseFreq'"],
            vec![],
        ),
        (
            ",\"pnoiseFreq\":300".to_string(),
            vec!["'pnoiseFreq' requires 'pnoisePeriod'"],
            vec![],
        ),
        (
            // The grouping wins over the PNoise values.
            ",\"pnoisePeriod\":0".to_string(),
            vec!["'pnoisePeriod' requires 'pnoiseHarmonics'"],
            vec!["invalid 'pnoisePeriod'"],
        ),
        (
            // A driven-invalid value beats the PNoise mutual
            // exclusion (validator order: driven pair first).
            format!(",\"pssPeriod\":0,\"pssTimeStep\":2e-6{full}"),
            vec!["'pssPeriod'"],
            vec!["mutually exclusive"],
        ),
        (
            // An invalid PXF value beats the PNoise/PXF mutual
            // exclusion (the PXF stage runs before the PNoise
            // stage, as in the validator).
            format!(
                ",\"pxfPeriod\":0,\"pxfHarmonics\":3,\
                 \"pxfInputSources\":[\"APROBE\"],\"pxfStartFrequency\":300,\
                 \"pxfStopFrequency\":1700,\"pxfPoints\":2{full}"
            ),
            vec!["invalid 'pxfPeriod'"],
            vec!["mutually exclusive", "pnoisePeriod"],
        ),
        (
            // A valid PXF group with an invalid PNoise value: the
            // PNoise mutual exclusion wins over the PNoise values.
            format!(",{PXF6}{}", pnoise_with("0", "3", "300")),
            vec!["'pxfPeriod'/'pnoisePeriod'", "mutually exclusive"],
            vec!["invalid 'pnoisePeriod'"],
        ),
    ];
    // Value refusals on an otherwise well-formed PNoise group.
    let value_cases: Vec<(String, Vec<&str>, Vec<&str>)> = vec![
        (
            pnoise_with("\"1ms\"", "3", "300"),
            vec!["'pnoisePeriod'"],
            vec![],
        ),
        (
            pnoise_with("null", "3", "300"),
            vec!["'pnoisePeriod'"],
            vec![],
        ),
        (
            pnoise_with("1e999", "3", "300"),
            vec!["'pnoisePeriod'"],
            vec![],
        ),
        (
            pnoise_with("0", "3", "300"),
            vec!["'pnoisePeriod'", "positive"],
            vec![],
        ),
        (
            pnoise_with("-1e-3", "3", "300"),
            vec!["'pnoisePeriod'", "positive"],
            vec![],
        ),
        (
            pnoise_with("1e-3", "0", "300"),
            vec!["'pnoiseHarmonics'", "between 1 and 10"],
            vec![],
        ),
        (
            pnoise_with("1e-3", "11", "300"),
            vec!["'pnoiseHarmonics'", "between 1 and 10"],
            vec![],
        ),
        (
            pnoise_with("1e-3", "1.5", "300"),
            vec!["'pnoiseHarmonics'", "must be an integer between 1 and 10"],
            vec![],
        ),
        (
            pnoise_with("1e-3", "\"3\"", "300"),
            vec!["'pnoiseHarmonics'", "must be an integer between 1 and 10"],
            vec![],
        ),
        (
            pnoise_with("1e-3", "null", "300"),
            vec!["'pnoiseHarmonics'", "must be an integer between 1 and 10"],
            vec![],
        ),
        (
            pnoise_with("1e-3", "3", "0"),
            vec!["'pnoiseFreq'", "positive"],
            vec![],
        ),
        (
            pnoise_with("1e-3", "3", "-300"),
            vec!["'pnoiseFreq'", "positive"],
            vec![],
        ),
        (
            pnoise_with("1e-3", "3", "\"300\""),
            vec!["'pnoiseFreq'"],
            vec![],
        ),
        (
            pnoise_with("1e-3", "3", "null"),
            vec!["'pnoiseFreq'"],
            vec![],
        ),
        (
            // The period value wins over the harmonics (validator
            // value order).
            pnoise_with("0", "0", "300"),
            vec!["invalid 'pnoisePeriod'"],
            vec!["pnoiseHarmonics"],
        ),
        (
            // The harmonics value wins over the frequency
            // (validator value order).
            pnoise_with("1e-3", "0", "0"),
            vec!["'pnoiseHarmonics'", "between 1 and 10"],
            vec!["pnoiseFreq"],
        ),
        (
            // DC crossing at f0 = 1000 Hz (period 1e-3): the
            // output frequency 1000 Hz lands on f + k*f0 = 0 at
            // k = -1, mirrored pure-value by the validator.
            pnoise_with("1e-3", "3", "1000"),
            vec![
                "'pnoiseFreq' must not cross DC at a sideband",
                "crosses DC at sideband k = -1",
                "output frequency",
            ],
            vec![],
        ),
        (
            // A crossing at the second sideband.
            pnoise_with("1e-3", "3", "2000"),
            vec!["must not cross DC", "crosses DC at sideband k = -2"],
            vec![],
        ),
        (
            // The frequency value wins over DC crossing (a
            // non-positive frequency is refused as a value first).
            pnoise_with("1e-3", "3", "0"),
            vec!["'pnoiseFreq'", "positive"],
            vec!["cross DC"],
        ),
    ];
    cases.extend(value_cases);

    let mut requests = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    let mut id = 0u64;
    for (tool, base) in &bases {
        for (suffix, fragments, forbidden) in &cases {
            id += 1;
            requests.push(tool_call(id, tool, &format!("{base}{suffix}}}")));
            expectations.push((-32602, fragments.clone(), forbidden.clone()));
        }
        // Well-formed PNoise groups pass argument validation and
        // reach the active-project check.
        for suffix in [
            full.clone(),
            pnoise_with("1e-3", "1", "300"),
            pnoise_with("1e-3", "3", "1700"),
            pnoise_with("2e-3", "10", "250"),
        ] {
            id += 1;
            requests.push(tool_call(id, tool, &format!("{base}{suffix}}}")));
            expectations.push((-32003, vec!["ICSTUDIO_ACTIVE_PROJECT"], vec![]));
        }
    }
    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), expectations.len());
    for (index, (response, (code, fragments, forbidden))) in
        responses.iter().zip(&expectations).enumerate()
    {
        assert_eq!(error_code(response), *code, "index {index}: {response:?}");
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
fn saved_pnoise_run_equals_direct_and_mixed_refused() {
    let root = rpnoise_project("saved");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_args = format!(
        "{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pnoise-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rpnoise\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PNOISE3},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"pnoise-corners\"}"),
        ],
    );
    let direct = structured(&responses[0]).clone();
    let saved_run = structured(&responses[2]);
    assert_eq!(
        saved_run, &direct,
        "saved PNoise run differs from the direct PNoise call"
    );
    // The persisted run both calls produced is a `pnoise`
    // manifest run.
    let run_id = saved_run
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pnoise");

    // Mixed specs (PNoise + each prior mode) are refused by name
    // -- at save when the store validator knows the arguments
    // (-32602), otherwise at run (store open / synthesis,
    // -32001). Accept either refusal point, as for PXF.
    for (name, extra) in [
        (
            "pnoise-both-driven",
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6".to_string(),
        ),
        (
            "pnoise-both-auto",
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11".to_string(),
        ),
        (
            "pnoise-both-hb",
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":3".to_string(),
        ),
        (
            "pnoise-both-dc",
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5".to_string(),
        ),
        (
            "pnoise-both-tran",
            ",\"tranStop\":2e-4,\"tranStep\":1e-6".to_string(),
        ),
        ("pnoise-both-ac", ",\"acFreq\":300".to_string()),
        ("pnoise-both-noise", ",\"noiseFreq\":300".to_string()),
        ("pnoise-both-pac", format!(",{PAC5}")),
        ("pnoise-both-pxf", format!(",{PXF6}")),
    ] {
        let both_spec = format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3}{extra}}}}}"
        );
        let responses = serve(
            &server,
            &[tool_call(
                7,
                "experiment.save",
                &format!("{{\"name\":\"{name}\",\"spec\":{both_spec}}}"),
            )],
        );
        let save_response = &responses[0];
        if save_response.get("error").is_some() {
            let code = error_code(save_response);
            assert!(code == -32602 || code == -32001, "{save_response:?}");
            assert!(
                error_message(save_response).contains("pnoisePeriod")
                    || error_message(save_response).contains("mutually exclusive"),
                "{}",
                error_message(save_response)
            );
        } else {
            let responses = serve(
                &server,
                &[tool_call(
                    8,
                    "experiment.run",
                    &format!("{{\"name\":\"{name}\"}}"),
                )],
            );
            let code = error_code(&responses[0]);
            assert!(code == -32001 || code == -32602, "{:?}", responses[0]);
            assert!(
                error_message(&responses[0]).contains("pnoisePeriod")
                    || error_message(&responses[0]).contains("mutually exclusive"),
                "{}",
                error_message(&responses[0])
            );
        }
    }

    // Hand-written spec files are refused at run time naming the
    // problem (validator at store open, or synthesis), before any
    // simulation: PNoise + PXF, PNoise + noise, an out-of-range
    // pnoiseHarmonics, a non-positive pnoiseFreq, pnoisePeriod
    // alone, and a DC-crossing frequency.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    let handwritten: [(&str, String, &str); 6] = [
        (
            "pnoise-both-pxf-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},{PXF6}}}}}"
            ),
            "pnoisePeriod",
        ),
        (
            "pnoise-both-noise-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PNOISE3},\"noiseFreq\":300}}}}"
            ),
            "pnoisePeriod",
        ),
        (
            "pnoise-alone-handwritten",
            "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"pnoisePeriod\":1e-3}}"
                .to_string(),
            "pnoisePeriod",
        ),
        (
            "pnoise-harmonics-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{}}}}}",
                pnoise_fragment("1e-3", "11", "300")
            ),
            "pnoiseHarmonics",
        ),
        (
            "pnoise-freq-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{}}}}}",
                pnoise_fragment("1e-3", "3", "0")
            ),
            "pnoiseFreq",
        ),
        (
            "pnoise-dccrossing-handwritten",
            "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rpnoise\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"pnoisePeriod\":1e-3,\"pnoiseHarmonics\":3,\
             \"pnoiseFreq\":1000}}"
                .to_string(),
            "cross DC",
        ),
    ];
    let mut requests = Vec::new();
    for (index, (name, document, _)) in handwritten.iter().enumerate() {
        std::fs::write(experiments.join(format!("{name}.json")), document).unwrap();
        requests.push(tool_call(
            10 + index as u64,
            "experiment.run",
            &format!("{{\"name\":\"{name}\"}}"),
        ));
    }
    let responses = serve(&server, &requests);
    for (index, (_, _, fragment)) in handwritten.iter().enumerate() {
        let code = error_code(&responses[index]);
        assert!(
            code == -32001 || code == -32602,
            "code {code}: {:?}",
            responses[index]
        );
        let message = error_message(&responses[index]);
        assert!(message.contains(fragment), "{message}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_tools_list_the_pnoise_properties_additively() {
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
        for (field, ty) in [
            ("pnoisePeriod", "number"),
            ("pnoiseHarmonics", "integer"),
            ("pnoiseFreq", "number"),
        ] {
            let property = properties
                .get(field)
                .unwrap_or_else(|| panic!("{name} {field} property"));
            assert_eq!(
                property.get("type").and_then(JsonValue::as_str),
                Some(ty),
                "{name} {field}: {property:?}"
            );
        }
        // The prior-mode properties are still listed beside the
        // new arguments.
        for field in [
            "pssPeriod",
            "pssTimeStep",
            "pssAutoPeriod",
            "pssAutoTimeStep",
            "hbPeriod",
            "hbHarmonics",
            "dcSource",
            "dcStart",
            "dcStop",
            "dcStep",
            "tranStop",
            "tranStep",
            "acFreq",
            "noiseFreq",
            "pacPeriod",
            "pacHarmonics",
            "pacInputSource",
            "pacStartFrequency",
            "pacStopFrequency",
            "pacPoints",
            "pxfPeriod",
            "pxfHarmonics",
            "pxfInputSources",
            "pxfStartFrequency",
            "pxfStopFrequency",
            "pxfPoints",
        ] {
            assert!(
                properties.get(field).is_some(),
                "{name} prior-mode {field} property missing"
            );
        }
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        for field in ["pnoisePeriod", "pnoiseHarmonics", "pnoiseFreq"] {
            assert!(!required.contains(&field), "{name}: {required:?}");
        }
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        assert!(
            description.contains("pnoisePeriod"),
            "{name}: {description}"
        );
        assert!(description.contains("pnoiseFreq"), "{name}: {description}");
        assert!(
            description.contains("mutually exclusive"),
            "{name}: {description}"
        );
        assert!(
            description.contains("periodic noise density"),
            "{name}: {description}"
        );
        assert!(description.contains("V/sqrt(Hz)"), "{name}: {description}");
        assert!(description.contains("HB-only"), "{name}: {description}");
        assert!(description.contains("pxfPeriod"), "{name}: {description}");
    }
    let _ = std::fs::remove_dir_all(root);
}
