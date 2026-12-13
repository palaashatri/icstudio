//! MCP `experiment.*` harmonic-balance measure mode: the paired
//! optional `hbPeriod`/`hbHarmonics` arguments (mutually exclusive
//! with either PSS pair) switch every measure/persist evaluation to
//! harmonic balance and measure the endpoint (tau = T) node voltage,
//! on the sine-RC fixture whose steady state is analytic. Covers the
//! analytic corners endpoint (including the persisted `hb` manifest
//! and the history descriptor, plus the absent-pair legacy
//! descriptor), Monte Carlo/yield spot shifts versus the operating
//! point, an optimize run converging to a finite objective, the
//! sensitivity gradient sign/magnitude, the
//! unpaired/invalid/mutual-exclusion `-32602`-before-`-32003`
//! validation matrix, saved-pair synthesis equality with a direct
//! call plus both-pairs/unpaired saved refusals, and the additive
//! TOOLS schemas.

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
        "icstudio-mcp-experiment-hb-{label}-{}-{}",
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

/// The analytic sine-RC steady-state endpoint at tau = T = 1 ms for a
/// series resistance `r` (ohms) into 1 uF: with omega = 2*pi*1kHz the
/// exact output is `sin(omega*t - atan(omega*tau)) / sqrt(1+(omega*tau)^2)`,
/// evaluated at `t = T` (one full stimulus period). Mirrors the
/// derivation in the `simulate` PSS/HB tests.
fn analytic_endpoint(r: f64) -> f64 {
    let omega = 2.0 * std::f64::consts::PI * 1e3;
    let omega_tau = omega * r * 1e-6;
    let gain = 1.0 / (1.0 + omega_tau * omega_tau).sqrt();
    gain * (omega * 1e-3 - omega_tau.atan()).sin()
}

/// The analytic derivative of [`analytic_endpoint`] with respect to
/// `r` at tau = T: with x = omega*r*C, the endpoint simplifies to
/// `-x/(1+x^2)` (because `omega*T = 2*pi`), so
/// `dE/dr = (dx/dr) * (x^2-1)/(1+x^2)^2`.
fn analytic_endpoint_derivative(r: f64) -> f64 {
    let omega = 2.0 * std::f64::consts::PI * 1e3;
    let x = omega * r * 1e-6;
    let dx_dr = omega * 1e-6;
    dx_dr * (x * x - 1.0) / (1.0 + x * x).powi(2)
}

/// Band for the analytic HB endpoint assertions. Derivation: the HB
/// reconstruction is spectral, so unlike PSS there is no
/// backward-Euler step error; for this linear RC sine the retained
/// fundamental is exact and the higher harmonics vanish. The
/// remaining errors are the `GMIN = 1e-12` shunt (~1e-9 V at these
/// admittances) and the Moderate Newton weighted stopping rule
/// (reltol 1e-6, abstol/vntol 1e-9), which bounds a coefficient
/// error by ~reltol * |coeff| (~1e-6 V here). The asserted 1e-5 band
/// keeps an order of magnitude of margin over that bound while
/// staying far tighter than any operating-point confusion (the OP
/// endpoint is 0).
const HB_BAND: f64 = 1e-5;

/// Stored sine-RC schematic with the series resistance taken from the
/// declared parameter `rval` (default `1k`): 1 kHz unit sine through
/// `rval` into 1 uF, so tau = 1 ms at the nominal value (stimulus
/// period = tau).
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
        "experiment-hb-demo",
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

const HB_PAIR: &str = "\"hbPeriod\":1e-3,\"hbHarmonics\":3";

#[test]
fn corners_hb_endpoint_matches_analytic_and_persists_hb_manifest() {
    let root = rcsine_project("corners");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // HB corners first (its history entry is entries[0] below).
            tool_call(
                1,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                     \"measure\":\"out\",{HB_PAIR},\"persist\":true}}"
                ),
            ),
            // The same sweep at the operating point measures the sine
            // source's DC value (0) at every corner.
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                 \"measure\":\"out\"}",
            ),
            tool_call(
                3,
                "experiment.history",
                "{\"schematic\":\"rcsine\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let body = structured(&responses[0]);
    let values = corner_values(body);
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = analytic_endpoint(r);
        assert!(
            (value - exact).abs() <= HB_BAND,
            "r={r} endpoint {value} vs analytic {exact}"
        );
    }
    // Persisted runs are HB runs: the manifest analysis is `hb`, and
    // the persisted trace ends at tau = T with the measured endpoint.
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
        assert_eq!(stored.manifest().analysis, "hb");
        let signal = stored.signals().get("out").unwrap_or_else(|| {
            panic!(
                "persisted out signal: {:?}",
                stored.signals().keys().collect::<Vec<_>>()
            )
        });
        let axis_end = *signal.axis.last().expect("persisted trace axis");
        assert!(
            (axis_end - 1e-3).abs() <= 1e-12,
            "persisted axis end {axis_end:e} vs period 1e-3"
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
    // The operating-point sweep is the legacy measure: 0 at both values,
    // clearly shifted from the HB endpoints.
    let op_values = corner_values(structured(&responses[1]));
    for (op, hb) in op_values.iter().zip(&values) {
        assert!(op.abs() <= 1e-9, "operating-point value {op}");
        assert!((hb - op).abs() > 0.05, "hb {hb} vs op {op}");
    }
    // The recorded inputHash is the legacy descriptor extended with the
    // HB pair LAST (no temperature/model/supply present here); the
    // absent-pair call hashes the legacy descriptor byte-identically.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rcsine",
        "rval",
        &["1k".to_string(), "2k".to_string()],
        "out",
    );
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"hbPeriod\":{},\"hbHarmonics\":3}}",
        icstudio_project::experiment_history_number(1e-3)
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
        "hb-extended descriptor: {expected}"
    );
    assert_eq!(
        entries[1].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&legacy).as_str()),
        "absent pair must keep the legacy descriptor: {legacy}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_and_yield_hb_spot_shift_vs_operating_point() {
    let root = rcsine_project("mc-yield");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let exact = analytic_endpoint(1000.0);
    let mc_args = |hb: bool| {
        format!(
            "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}]{} }}",
            if hb { format!(",{HB_PAIR}") } else { String::new() }
        )
        .replace("} }", "}}")
    };
    let yield_args = |hb: bool| {
        format!(
            "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"seed\":7,\"samples\":4,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}],\
             \"spec\":{{\"low\":-0.17,\"high\":-0.14}}{} }}",
            if hb { format!(",{HB_PAIR}") } else { String::new() }
        )
        .replace("} }", "}}")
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
    // Every HB sample lands near the analytic endpoint at rval ~= 1000
    // (stddev 10 ohms moves the endpoint by ~1.5e-3, far inside the
    // band); the operating-point samples measure 0, so the HB shift is
    // clear.
    let hb_samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(hb_samples.len(), 3);
    for sample in hb_samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - exact).abs() <= 0.02,
            "hb sample {value} vs analytic {exact}"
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
    assert!(op_first.abs() <= 1e-9, "op sample {op_first}");
    // The spec window brackets the HB endpoint but not the operating
    // point, so HB yield is 1 and the legacy yield is 0.
    let hb_yield = structured(&responses[2]);
    assert_eq!(hb_yield.get("passing").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(
        hb_yield.get("yield").and_then(JsonValue::as_f64),
        Some(1.0),
        "{hb_yield:?}"
    );
    assert_eq!(
        hb_yield.get("failedMeasures").and_then(JsonValue::as_i64),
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
fn optimize_and_sensitivity_hb() {
    let root = rcsine_project("opt-sens");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // The endpoint at rval=2000 is the optimize target; the start is
    // rval=1000. The measured HB endpoint function is monotone in
    // rval, so the normalized-box minimizer converges to a finite
    // near-zero objective near 2000 ohms.
    let target = analytic_endpoint(2000.0);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"target\":{target},\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     \"hbPeriod\":1e-3,\"hbHarmonics\":3,\"maxIterations\":250,\"tolerance\":1e-6}}"
                ),
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"parameters\":[\"rval\"],{HB_PAIR}}}"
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

    // Sensitivity at the nominal 1k: the endpoint rises with rval
    // (less negative), so the gradient is positive and matches the
    // analytic derivative; the relative sensitivity is near -0.95.
    let body = structured(&responses[1]);
    let nominal = body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .expect("nominal output");
    let exact = analytic_endpoint(1000.0);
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
    let exact_gradient = analytic_endpoint_derivative(1000.0);
    assert!(gradient > 0.0, "gradient sign: {gradient}");
    assert!(
        (0.8 * exact_gradient..=1.2 * exact_gradient).contains(&gradient),
        "gradient {gradient} vs analytic {exact_gradient} (body: {body:?})"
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
fn hb_pair_validation_is_32602_before_the_active_project_check_on_all_kinds() {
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
             \"spec\":{\"low\":-0.17,\"high\":-0.14}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"rcsine\",\"measure\":\"out\",\"target\":-0.079,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"rcsine\",\"measure\":\"out\",\"parameters\":[\"rval\"]",
        ),
    ];
    // (suffix, expected -32602 message fragments, forbidden fragments):
    // unpaired naming the missing partner first, each field's
    // invalid-value refusal, the PSS/HB mutual exclusions naming both
    // pairs, and a driven-invalid value beating the HB mutual
    // exclusion (validator order).
    let cases: [(&str, &[&str], &[&str]); 14] = [
        (
            ",\"hbPeriod\":1e-3",
            &["'hbPeriod' requires 'hbHarmonics'"],
            &[],
        ),
        (
            ",\"hbHarmonics\":3",
            &["'hbHarmonics' requires 'hbPeriod'"],
            &[],
        ),
        (",\"hbPeriod\":0,\"hbHarmonics\":3", &["'hbPeriod'"], &[]),
        (",\"hbPeriod\":null,\"hbHarmonics\":3", &["'hbPeriod'"], &[]),
        (
            ",\"hbPeriod\":\"1ms\",\"hbHarmonics\":3",
            &["'hbPeriod'"],
            &[],
        ),
        (
            ",\"hbPeriod\":1e999,\"hbHarmonics\":3",
            &["'hbPeriod'"],
            &[],
        ),
        (
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":0",
            &["'hbHarmonics'", "between 1 and 10"],
            &[],
        ),
        (
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":11",
            &["'hbHarmonics'", "between 1 and 10"],
            &[],
        ),
        (
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":1.5",
            &["'hbHarmonics'", "must be an integer between 1 and 10"],
            &[],
        ),
        (
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":\"5\"",
            &["'hbHarmonics'", "must be an integer between 1 and 10"],
            &[],
        ),
        (
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":null",
            &["'hbHarmonics'", "must be an integer between 1 and 10"],
            &[],
        ),
        (
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\
             \"hbPeriod\":1e-3,\"hbHarmonics\":3",
            &["'pssPeriod'/'hbPeriod'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11,\
             \"hbPeriod\":1e-3,\"hbHarmonics\":3",
            &["'pssAutoPeriod'/'hbPeriod'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"pssPeriod\":0,\"pssTimeStep\":2e-6,\
             \"hbPeriod\":1e-3,\"hbHarmonics\":3",
            &["'pssPeriod'"],
            &["mutually exclusive"],
        ),
    ];
    let mut requests = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    let mut id = 0u64;
    for (tool, base) in &bases {
        for (suffix, fragments, forbidden) in &cases {
            id += 1;
            requests.push(tool_call(id, tool, &format!("{base}{suffix}}}")));
            expectations.push((-32602, fragments.to_vec(), forbidden.to_vec()));
        }
        // A well-formed HB pair passes argument validation and reaches
        // the active-project check.
        id += 1;
        requests.push(tool_call(id, tool, &format!("{base},{HB_PAIR}}}")));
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
fn saved_hb_run_equals_direct_and_both_pairs_refused() {
    let root = rcsine_project("saved");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_args = format!(
        "{{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{HB_PAIR},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"hb-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{HB_PAIR},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"hb-corners\"}"),
        ],
    );
    let direct = structured(&responses[0]).clone();
    let saved_run = structured(&responses[2]);
    assert_eq!(
        saved_run, &direct,
        "saved HB run differs from the direct HB call"
    );
    // The persisted run both calls produced is an `hb` manifest run.
    let run_id = saved_run
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "hb");

    // Both pairs together (driven + HB, and autonomous + HB) and an
    // unpaired HB period are refused by name -- at save when the store
    // validator knows the pair (-32602), otherwise at run (store open
    // / synthesis, -32001). Accept either refusal point, as for PSS.
    for (name, extra) in [
        (
            "hb-both-driven",
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6".to_string(),
        ),
        (
            "hb-both-auto",
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11".to_string(),
        ),
    ] {
        let both_spec = format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcsine\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{HB_PAIR}{extra}}}}}"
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
                error_message(save_response).contains("hbPeriod")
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
                error_message(&responses[0]).contains("hbPeriod")
                    || error_message(&responses[0]).contains("mutually exclusive"),
                "{}",
                error_message(&responses[0])
            );
        }
    }

    // Hand-written spec files are refused at run time naming the
    // problem (validator at store open, or synthesis), before any
    // simulation: both PSS pairs with HB, and an unpaired HB period.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    std::fs::write(
        experiments.join("hb-both-driven-handwritten.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcsine\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{HB_PAIR},\
             \"pssPeriod\":1e-3,\"pssTimeStep\":2e-6}}}}"
        ),
    )
    .unwrap();
    std::fs::write(
        experiments.join("hb-both-auto-handwritten.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcsine\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{HB_PAIR},\
             \"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11}}}}"
        ),
    )
    .unwrap();
    std::fs::write(
        experiments.join("hb-unpaired.json"),
        "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcsine\",\"param\":\"rval\",\
         \"values\":[\"1k\"],\"measure\":\"out\",\"hbPeriod\":1e-3}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                6,
                "experiment.run",
                "{\"name\":\"hb-both-driven-handwritten\"}",
            ),
            tool_call(
                7,
                "experiment.run",
                "{\"name\":\"hb-both-auto-handwritten\"}",
            ),
            tool_call(8, "experiment.run", "{\"name\":\"hb-unpaired\"}"),
        ],
    );
    for (index, fragment) in [(0usize, "hbPeriod"), (1, "hbPeriod"), (2, "hbHarmonics")] {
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
fn experiment_tools_list_the_hb_properties_additively() {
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
        for (field, ty) in [("hbPeriod", "number"), ("hbHarmonics", "integer")] {
            let property = properties
                .get(field)
                .unwrap_or_else(|| panic!("{name} {field} property"));
            assert_eq!(
                property.get("type").and_then(JsonValue::as_str),
                Some(ty),
                "{name} {field}: {property:?}"
            );
        }
        // The PSS properties are still listed beside the new pair.
        for field in [
            "pssPeriod",
            "pssTimeStep",
            "pssAutoPeriod",
            "pssAutoTimeStep",
        ] {
            assert!(
                properties.get(field).is_some(),
                "{name} PSS {field} property missing"
            );
        }
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert!(!required.contains(&"hbPeriod"), "{name}: {required:?}");
        assert!(!required.contains(&"hbHarmonics"), "{name}: {required:?}");
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        assert!(description.contains("hbPeriod"), "{name}: {description}");
        assert!(description.contains("hbHarmonics"), "{name}: {description}");
        assert!(
            description.contains("mutually exclusive"),
            "{name}: {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
