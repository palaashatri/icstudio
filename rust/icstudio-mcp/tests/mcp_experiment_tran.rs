//! MCP `experiment.*` transient measure mode: the paired optional
//! `tranStop`/`tranStep` arguments (mutually exclusive with either
//! PSS pair, with the HB pair, and with the DC quad) switch every
//! measure/persist evaluation to a fixed-step transient and measure
//! the endpoint (final time sample) node voltage, on the sine-RC
//! fixture whose backward-Euler endpoint is analytic in-test.
//! Covers the analytic corners endpoint (including the persisted
//! `tran` manifest and the history descriptor, plus the absent-pair
//! legacy descriptor), Monte Carlo/yield spot shifts versus the
//! operating point, an optimize run converging to a finite
//! objective, the sensitivity gradient sign/magnitude, the
//! unpaired/invalid/mutual-exclusion/step-count
//! `-32602`-before-`-32003` validation matrix, saved-pair synthesis
//! equality with a direct call plus mixed saved refusals, and the
//! additive TOOLS schemas.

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
        "icstudio-mcp-experiment-tran-{label}-{}-{}",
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

/// Transient stop/step of the analytic runs below: 200 fixed steps
/// to 0.2 ms (one fifth of the stimulus period, tau/5 at `rval=1k`).
const TRAN_STOP: f64 = 2e-4;
const TRAN_STEP: f64 = 1e-6;

/// The exact backward-Euler endpoint at `tranStop` for the sine-RC
/// fixture with series resistance `r` (ohms) into 1 uF, driven by
/// the unit 1 kHz sine from the zero operating point. The engine's
/// fixed-step transient stamps the capacitor's backward-Euler
/// companion (`C/h` conductance with `C/h * v_prev` history), so
/// with `alpha = h/tau`, `tau = r*C`, the output obeys the exact
/// recurrence `v_k = q*v_{k-1} + (1-q)*u_k`, `q = 1/(1+alpha)`,
/// starting at `v_0 = 0` (the operating-point capacitor voltage:
/// the sine source is 0 at t = 0) and sampling the source at each
/// step end `t_k = k*h`. This recurrence, not the continuous-time
/// solution, is the engine's discrete endpoint, so it is the oracle
/// the assertions compare against.
fn be_endpoint(r: f64) -> f64 {
    let tau = r * 1e-6;
    let alpha = TRAN_STEP / tau;
    let q = 1.0 / (1.0 + alpha);
    let steps = (TRAN_STOP / TRAN_STEP).round() as usize;
    let mut v = 0.0f64;
    for k in 1..=steps {
        let t = k as f64 * TRAN_STEP;
        let u = (2.0 * std::f64::consts::PI * 1e3 * t).sin();
        v = q * v + (1.0 - q) * u;
    }
    v
}

/// Band for the analytic tran endpoint assertions. Derivation: the
/// recurrence above is the engine's own backward-Euler discretization
/// of this linear circuit, so there is no integration error left to
/// budget; the remaining errors are the `GMIN = 1e-12` shunt
/// (~1e-9 relative at these admittances), the Moderate Newton
/// weighted stopping rule (reltol 1e-6, worth ~1e-7 V on a ~0.1 V
/// endpoint, and the linear step solves essentially exactly), and
/// the six-significant-digit JSON rendering (~5e-7 relative). The
/// asserted 1e-5 band keeps an order of magnitude of margin over
/// that combined bound while staying far tighter than any
/// operating-point confusion (the OP endpoint is 0).
const TRAN_BAND: f64 = 1e-5;

/// Stored sine-RC schematic with the series resistance taken from
/// the declared parameter `rval` (default `1k`): 1 kHz unit sine
/// through `rval` into 1 uF, so tau = 1 ms at the nominal value.
/// Mirrors the HB fixture.
fn rcsine() -> Schematic {
    Schematic::new("rcsine")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "sine:0,1,1k,0,0")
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

fn rcsine_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "experiment-tran-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rcsine()).unwrap();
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

const TRAN_PAIR: &str = "\"tranStop\":2e-4,\"tranStep\":1e-6";

#[test]
fn corners_tran_endpoint_matches_backward_euler_and_persists_tran_manifest() {
    let root = rcsine_project("corners");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Tran corners first (its history entry is entries[0] below).
            tool_call(
                1,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                     \"measure\":\"out\",{TRAN_PAIR},\"persist\":true}}"
                ),
            ),
            // The same sweep at the operating point measures the sine
            // source's DC value (0) through the divider: 0.
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                 \"measure\":\"out\"}",
            ),
            // Measuring the driven node itself reads the source
            // waveform at the final sample, sin(2*pi*1k*2e-4).
            tool_call(
                3,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"in\",{TRAN_PAIR}}}"
                ),
            ),
            tool_call(
                4,
                "experiment.history",
                "{\"schematic\":\"rcsine\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let body = structured(&responses[0]);
    let values = corner_values(body);
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = be_endpoint(r);
        assert!(
            (value - exact).abs() <= TRAN_BAND,
            "r={r} endpoint {value} vs backward-Euler analytic {exact}"
        );
    }
    // Persisted runs are transients: the manifest analysis is `tran`,
    // and the persisted trace ends at tranStop with the measured
    // endpoint.
    let run_ids = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(run_ids.len(), 2);
    for (index, run_id) in run_ids.iter().enumerate() {
        let run_id = run_id.as_str().expect("persisted run id");
        let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
            .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
        assert_eq!(stored.manifest().run_id, run_id);
        assert_eq!(stored.manifest().analysis, "tran");
        let signal = stored.signals().get("out").unwrap_or_else(|| {
            panic!(
                "persisted out signal: {:?}",
                stored.signals().keys().collect::<Vec<_>>()
            )
        });
        let axis_end = *signal.axis.last().expect("persisted trace axis");
        assert!(
            (axis_end - TRAN_STOP).abs() <= 1e-12,
            "persisted axis end {axis_end} vs tranStop {TRAN_STOP}"
        );
        let endpoint = *signal.values.last().expect("persisted trace values");
        // The JSON corner value carries six significant digits, so it
        // agrees with the persisted endpoint to ~1e-6, not bit-exactly.
        assert!(
            (endpoint - values[index]).abs() <= 2e-6,
            "persisted endpoint {endpoint} vs corner value {}",
            values[index]
        );
    }
    // The operating-point sweep is the legacy measure (0 at both
    // corners), clearly shifted from the tran endpoints.
    let op_values = corner_values(structured(&responses[1]));
    for op in &op_values {
        assert!(op.abs() <= TRAN_BAND, "operating-point value {op} vs 0");
    }
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = be_endpoint(r);
        assert!(
            (value - exact).abs() <= TRAN_BAND && exact.abs() > 0.03,
            "tran endpoint {value} vs analytic {exact} (r={r})"
        );
    }
    // The driven node itself measures the source waveform at the
    // final sample, sin(2*pi*1k*tranStop) = sin(0.4*pi).
    let driven_values = corner_values(structured(&responses[2]));
    let exact_driven = (2.0 * std::f64::consts::PI * 1e3 * TRAN_STOP).sin();
    assert!(
        (driven_values[0] - exact_driven).abs() <= TRAN_BAND,
        "driven-node endpoint {} vs analytic {exact_driven}",
        driven_values[0]
    );
    // The recorded inputHash is the legacy descriptor extended with
    // the tran pair LAST (no temperature/model/supply present here);
    // the absent-pair call hashes the legacy descriptor
    // byte-identically.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rcsine",
        "rval",
        &["1k".to_string(), "2k".to_string()],
        "out",
    );
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"tranStop\":{},\"tranStep\":{}}}",
        icstudio_project::experiment_history_number(TRAN_STOP),
        icstudio_project::experiment_history_number(TRAN_STEP)
    ));
    let expected_hash = icstudio_project::experiment_history_input_hash(&expected);
    let entries = structured(&responses[3])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 3);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(expected_hash.as_str()),
        "tran-extended descriptor: {expected}"
    );
    assert_eq!(
        entries[1].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&legacy).as_str()),
        "absent pair must keep the legacy descriptor: {legacy}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_and_yield_tran_spot_shift_vs_operating_point() {
    let root = rcsine_project("mc-yield");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let exact = be_endpoint(1000.0);
    let mc_args = |tran: bool| {
        let suffix = if tran {
            format!(",{TRAN_PAIR}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}]{suffix}}}"
        )
    };
    let yield_args = |tran: bool| {
        let suffix = if tran {
            format!(",{TRAN_PAIR}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"seed\":7,\"samples\":4,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}],\
             \"spec\":{{\"low\":{},\"high\":{}}}{suffix}}}",
            exact - 0.02,
            exact + 0.02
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
    // Every tran sample lands near the backward-Euler endpoint at
    // rval ~= 1000 (stddev 10 ohms moves it by ~1e-4, far inside the
    // band); the operating-point samples measure 0, so the tran
    // shift is clear.
    let tran_samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(tran_samples.len(), 3);
    for sample in tran_samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - exact).abs() <= 0.02,
            "tran sample {value} vs analytic {exact}"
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
    assert!(op_first.abs() <= 0.02, "op sample {op_first}");
    // The spec window brackets the tran endpoint but not the
    // operating point, so tran yield is 1 and the legacy yield is 0.
    let tran_yield = structured(&responses[2]);
    assert_eq!(
        tran_yield.get("passing").and_then(JsonValue::as_i64),
        Some(4)
    );
    assert_eq!(
        tran_yield.get("yield").and_then(JsonValue::as_f64),
        Some(1.0),
        "{tran_yield:?}"
    );
    assert_eq!(
        tran_yield.get("failedMeasures").and_then(JsonValue::as_i64),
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
fn optimize_and_sensitivity_tran() {
    let root = rcsine_project("opt-sens");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // The endpoint at rval=2000 (the backward-Euler value) is the
    // optimize target; the start is rval=1000. The measured endpoint
    // decreases monotonically in rval on [500, 3000], so the
    // normalized-box minimizer converges to a finite near-zero
    // objective near 2000 ohms.
    let target = be_endpoint(2000.0);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"target\":{target},\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     {TRAN_PAIR},\"maxIterations\":250,\"tolerance\":1e-6}}"
                ),
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"parameters\":[\"rval\"],{TRAN_PAIR}}}"
                ),
            ),
        ],
    );
    let body = structured(&responses[0]);
    let objective = body
        .get("objective")
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("finite objective: {body:?}"));
    assert!(
        objective.is_finite() && objective < 1e-4,
        "objective {objective}"
    );
    let best = body
        .get("parameters")
        .and_then(|parameters| parameters.get("rval"))
        .and_then(JsonValue::as_f64)
        .expect("best rval");
    assert!(
        (1500.0..=2500.0).contains(&best),
        "best rval {best} near the 2000-ohm optimum"
    );

    // Sensitivity at the nominal 1k: the backward-Euler endpoint
    // falls as rval rises, so the gradient is negative. The expected
    // gradient is the central finite difference of the in-test
    // backward-Euler recurrence at the engine's own perturbation
    // (`h = stepScale * 1e-6 * (1 + |x|)` with stepScale 1), so the
    // comparison is against the discrete oracle, not the
    // continuous-time derivative.
    let body = structured(&responses[1]);
    let nominal = body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .expect("nominal output");
    let exact = be_endpoint(1000.0);
    assert!(
        (nominal - exact).abs() <= 1e-3,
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
    let exact_gradient = (be_endpoint(1000.0 + h_fd) - be_endpoint(1000.0 - h_fd)) / (2.0 * h_fd);
    assert!(gradient < 0.0, "gradient sign: {gradient}");
    assert!(
        exact_gradient < 0.0,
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
fn tran_pair_validation_is_32602_before_the_active_project_check_on_all_kinds() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    // Otherwise-valid argument objects per kind (the suffix is
    // appended before the closing brace).
    let bases: [(&str, &str); 5] = [
        (
            "experiment.corners",
            "{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"",
        ),
        (
            "experiment.montecarlo",
            "{\"schematic\":\"rcsine\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}]",
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"rcsine\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}],\
             \"spec\":{\"low\":0.08,\"high\":0.12}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"rcsine\",\"measure\":\"out\",\"target\":0.05,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"rcsine\",\"measure\":\"out\",\"parameters\":[\"rval\"]",
        ),
    ];
    // (suffix, expected -32602 message fragments, forbidden fragments):
    // each unpaired refusal naming the missing partner, each field's
    // invalid-value refusal (wrong-typed including null, non-finite,
    // at/below zero), the core step-count bound (a rounded count of
    // 0 when the step dwarfs the stop, and above 10000000), the
    // mutual exclusions vs every prior mode naming both modes
    // (driven wording first, mutual before pairing), and the
    // precedence pins: the DC mutual exclusion wins over the tran
    // mutual exclusion (DC stage first), an unpaired HB key wins
    // over the tran mutual (HB stage first), a driven-invalid value
    // beats the tran mutual (validator order), and an invalid DC
    // value beats the tran mutual (DC values before the tran stage).
    let cases: &[(&str, &[&str], &[&str])] = &[
        (
            ",\"tranStop\":2e-4",
            &["'tranStop' requires 'tranStep'", "must be given together"],
            &[],
        ),
        (
            ",\"tranStep\":1e-6",
            &["'tranStep' requires 'tranStop'"],
            &[],
        ),
        (
            ",\"tranStop\":\"2e-4\",\"tranStep\":1e-6",
            &["'tranStop'"],
            &[],
        ),
        (",\"tranStop\":null,\"tranStep\":1e-6", &["'tranStop'"], &[]),
        (
            ",\"tranStop\":1e999,\"tranStep\":1e-6",
            &["'tranStop'"],
            &[],
        ),
        (
            ",\"tranStop\":0,\"tranStep\":1e-6",
            &["'tranStop'", "positive"],
            &[],
        ),
        (
            ",\"tranStop\":-2e-4,\"tranStep\":1e-6",
            &["'tranStop'", "positive"],
            &[],
        ),
        (
            ",\"tranStop\":2e-4,\"tranStep\":\"1e-6\"",
            &["'tranStep'"],
            &[],
        ),
        (",\"tranStop\":2e-4,\"tranStep\":null", &["'tranStep'"], &[]),
        (
            ",\"tranStop\":2e-4,\"tranStep\":1e999",
            &["'tranStep'"],
            &[],
        ),
        (
            ",\"tranStop\":2e-4,\"tranStep\":0",
            &["'tranStep'", "positive"],
            &[],
        ),
        (
            ",\"tranStop\":2e-4,\"tranStep\":-1e-6",
            &["'tranStep'", "positive"],
            &[],
        ),
        (
            // round(tranStop/tranStep) = round(0.01) = 0: out of range.
            // (No step<=stop rule beyond the count: a step larger
            // than the stop whose ratio still rounds to >= 1, e.g.
            // stop 1e-3 step 1.4e-3, stays valid -- see the
            // well-formed case below.)
            ",\"tranStop\":1e-3,\"tranStep\":0.1",
            &["'tranStop'/'tranStep'", "step count is out of range"],
            &[],
        ),
        (
            // round(1 / 1e-8) = 100000000 > 10000000: out of range.
            ",\"tranStop\":1,\"tranStep\":1e-8",
            &["'tranStop'/'tranStep'", "step count is out of range"],
            &[],
        ),
        (
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"tranStop\":2e-4,\"tranStep\":1e-6",
            &["'pssPeriod'/'tranStop'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11,\
             \"tranStop\":2e-4,\"tranStep\":1e-6",
            &["'pssAutoPeriod'/'tranStop'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":3,\"tranStop\":2e-4,\"tranStep\":1e-6",
            &["'hbPeriod'/'tranStop'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5,\
             \"tranStop\":2e-4,\"tranStep\":1e-6",
            &["'dcSource'/'tranStop'", "mutually exclusive"],
            &[],
        ),
        (
            // A partial tran pair with a driven pair: the mutual
            // exclusion wins over the pairing.
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"tranStop\":2e-4",
            &["'pssPeriod'/'tranStop'", "mutually exclusive"],
            &["requires 'tranStep'"],
        ),
        (
            // Driven + DC + tran: the DC stage's mutual exclusion
            // against the driven pair fires before the tran stage.
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\
             \"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5,\
             \"tranStop\":2e-4,\"tranStep\":1e-6",
            &["'pssPeriod'/'dcSource'", "mutually exclusive"],
            &[
                "'tranStop'",
                "mutually exclusive; pssPeriod/pssTimeStep and tranStop",
            ],
        ),
        (
            // An unpaired HB key: the HB pairing (earlier stage) wins
            // over the tran mutual exclusion.
            ",\"hbPeriod\":1e-3,\"tranStop\":2e-4,\"tranStep\":1e-6",
            &["'hbPeriod' requires 'hbHarmonics'"],
            &["mutually exclusive"],
        ),
        (
            // A driven-invalid value beats the tran mutual exclusion
            // (validator order: driven pair first).
            ",\"pssPeriod\":0,\"pssTimeStep\":2e-6,\"tranStop\":2e-4,\"tranStep\":1e-6",
            &["'pssPeriod'"],
            &["mutually exclusive"],
        ),
        (
            // An invalid DC value beats the tran mutual exclusion
            // (DC values are validated before the tran stage).
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0,\
             \"tranStop\":2e-4,\"tranStep\":1e-6",
            &["'dcStep'", "positive"],
            &["mutually exclusive"],
        ),
    ];
    let mut requests = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    let mut id = 0u64;
    for (tool, base) in &bases {
        for (suffix, fragments, forbidden) in cases {
            id += 1;
            requests.push(tool_call(id, tool, &format!("{base}{suffix}}}")));
            expectations.push((-32602, fragments.to_vec(), forbidden.to_vec()));
        }
        // A well-formed tran pair passes argument validation and
        // reaches the active-project check. The second form pins
        // that a step larger than the stop whose ratio still rounds
        // to at least one step (round(1e-3/1.4e-3) = 1) is valid.
        id += 1;
        requests.push(tool_call(id, tool, &format!("{base},{TRAN_PAIR}}}")));
        expectations.push((-32003, vec!["ICSTUDIO_ACTIVE_PROJECT"], vec![]));
        id += 1;
        requests.push(tool_call(
            id,
            tool,
            &format!("{base},\"tranStop\":1e-3,\"tranStep\":1.4e-3}}"),
        ));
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
fn saved_tran_run_equals_direct_and_mixed_refused() {
    let root = rcsine_project("saved");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_args = format!(
        "{{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{TRAN_PAIR},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"tran-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{TRAN_PAIR},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"tran-corners\"}"),
        ],
    );
    let direct = structured(&responses[0]).clone();
    let saved_run = structured(&responses[2]);
    assert_eq!(
        saved_run, &direct,
        "saved tran run differs from the direct tran call"
    );
    // The persisted run both calls produced is a `tran` manifest run.
    let run_id = saved_run
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "tran");

    // Mixed specs (driven + tran, autonomous + tran, HB + tran,
    // DC + tran) are refused by name -- at save when the store
    // validator knows the pair (-32602), otherwise at run (store
    // open / synthesis, -32001). Accept either refusal point, as
    // for DC.
    for (name, extra) in [
        (
            "tran-both-driven",
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6".to_string(),
        ),
        (
            "tran-both-auto",
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11".to_string(),
        ),
        (
            "tran-both-hb",
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":3".to_string(),
        ),
        (
            "tran-both-dc",
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5".to_string(),
        ),
    ] {
        let both_spec = format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcsine\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{TRAN_PAIR}{extra}}}}}"
        );
        let responses = serve(
            &server,
            &[tool_call(
                4,
                "experiment.save",
                &format!("{{\"name\":\"{name}\",\"spec\":{both_spec}}}"),
            )],
        );
        let save_response = &responses[0];
        if save_response.get("error").is_some() {
            let code = error_code(save_response);
            assert!(code == -32602 || code == -32001, "{save_response:?}");
            assert!(
                error_message(save_response).contains("tranStop")
                    || error_message(save_response).contains("mutually exclusive"),
                "{}",
                error_message(save_response)
            );
        } else {
            let responses = serve(
                &server,
                &[tool_call(
                    5,
                    "experiment.run",
                    &format!("{{\"name\":\"{name}\"}}"),
                )],
            );
            let code = error_code(&responses[0]);
            assert!(code == -32001 || code == -32602, "{:?}", responses[0]);
            assert!(
                error_message(&responses[0]).contains("tranStop")
                    || error_message(&responses[0]).contains("mutually exclusive"),
                "{}",
                error_message(&responses[0])
            );
        }
    }

    // Hand-written spec files are refused at run time naming the
    // problem (validator at store open, or synthesis), before any
    // simulation: both modes together (driven + tran, DC + tran)
    // and a partial pair.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    std::fs::write(
        experiments.join("tran-both-driven-handwritten.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcsine\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{TRAN_PAIR},\
             \"pssPeriod\":1e-3,\"pssTimeStep\":2e-6}}}}"
        ),
    )
    .unwrap();
    std::fs::write(
        experiments.join("tran-both-dc-handwritten.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcsine\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{TRAN_PAIR},\
             \"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5}}}}"
        ),
    )
    .unwrap();
    std::fs::write(
        experiments.join("tran-partial.json"),
        "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcsine\",\"param\":\"rval\",\
         \"values\":[\"1k\"],\"measure\":\"out\",\"tranStop\":2e-4}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                6,
                "experiment.run",
                "{\"name\":\"tran-both-driven-handwritten\"}",
            ),
            tool_call(
                7,
                "experiment.run",
                "{\"name\":\"tran-both-dc-handwritten\"}",
            ),
            tool_call(8, "experiment.run", "{\"name\":\"tran-partial\"}"),
        ],
    );
    for (index, fragment) in [(0usize, "tranStop"), (1, "tranStop"), (2, "tranStep")] {
        let code = error_code(&responses[index]);
        assert!(
            code == -32001 || code == -32602,
            "code {code}: {:?}",
            responses[index]
        );
        let message = error_message(&responses[index]);
        assert!(
            message.contains(fragment) || message.contains("mutually exclusive"),
            "{message}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_tools_list_the_tran_properties_additively() {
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
        for field in ["tranStop", "tranStep"] {
            let property = properties
                .get(field)
                .unwrap_or_else(|| panic!("{name} {field} property"));
            assert_eq!(
                property.get("type").and_then(JsonValue::as_str),
                Some("number"),
                "{name} {field}: {property:?}"
            );
        }
        // The PSS/HB/DC properties are still listed beside the new pair.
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
        for field in ["tranStop", "tranStep"] {
            assert!(!required.contains(&field), "{name}: {required:?}");
        }
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        assert!(description.contains("tranStop"), "{name}: {description}");
        assert!(description.contains("tranStep"), "{name}: {description}");
        assert!(
            description.contains("mutually exclusive"),
            "{name}: {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
