//! MCP `experiment.*` AC measure mode: the optional single
//! `acFreq` argument (mutually exclusive with either PSS pair, with
//! the HB pair, with the DC quad, and with the Tran pair) switches
//! every measure/persist evaluation to a single-frequency AC
//! analysis and measures the node voltage magnitude at `acFreq`, on
//! the unit-phasor RC-lowpass fixture whose magnitude is analytic
//! in-test. Covers the analytic corners magnitude (including the
//! persisted `ac` manifest and the history descriptor, plus the
//! absent-argument legacy descriptor), Monte Carlo/yield spot
//! shifts versus the operating point, an optimize run converging
//! to a finite objective, the sensitivity gradient sign/magnitude,
//! the invalid/mutual-exclusion `-32602`-before-`-32003` validation
//! matrix, saved-`acFreq` synthesis equality with a direct call
//! plus mixed saved refusals, and the additive TOOLS schemas.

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
        "icstudio-mcp-experiment-ac-{label}-{}-{}",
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

/// The single AC frequency of the analytic runs below: the RC
/// lowpass cutoff at the nominal `rval=1k` into 1 uF,
/// `fc = 1/(2*pi*1e3*1e-6)`.
fn ac_freq() -> f64 {
    1.0 / (2.0 * std::f64::consts::PI * 1000.0 * 1e-6)
}

/// The exact magnitude at `ac_freq()` for the unit-phasor RC
/// lowpass with series resistance `r` (ohms) into 1 uF:
/// `|H| = 1/sqrt(1 + (f/fc)^2)` with `fc = 1/(2*pi*r*C)`, i.e.
/// `1/sqrt(1 + (2*pi*f*r*C)^2)`. At `r=1k` the frequency is the
/// cutoff, so `|H| = 1/sqrt(2)`; at `r=2k`, `|H| = 1/sqrt(5)`.
fn magnitude(r: f64) -> f64 {
    let omega_rc = 2.0 * std::f64::consts::PI * ac_freq() * r * 1e-6;
    1.0 / (1.0 + omega_rc * omega_rc).sqrt()
}

/// Band for the analytic AC magnitude assertions. Derivation: the
/// magnitude is the closed form of this linear circuit's phasor
/// solution, so there is no discretization error to budget; the
/// remaining errors are the `GMIN = 1e-12` shunt (~1e-9 relative
/// at these admittances), the Moderate Newton stopping rule
/// (reltol 1e-6, but the operating point here is identically zero
/// and the complex AC solve is direct), and the
/// six-significant-digit JSON rendering (~5e-7 relative). The
/// asserted 1e-5 band keeps an order of magnitude of margin over
/// that combined bound while staying far tighter than any
/// operating-point confusion (the OP magnitude-equivalent is 0).
const AC_BAND: f64 = 1e-5;

/// Stored unit-phasor RC schematic with the series resistance taken
/// from the declared parameter `rval` (default `1k`): a unit AC
/// phasor source (DC value 0, `ac` parameter 1) through `rval`
/// into 1 uF. Mirrors the tran fixture's topology.
fn rcac() -> Schematic {
    Schematic::new("rcac")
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
                .with_parameter("ac", "1")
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

fn rcac_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "experiment-ac-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rcac()).unwrap();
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
fn corners_ac_magnitude_matches_rc_lowpass_and_persists_ac_manifest() {
    let root = rcac_project("corners");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let freq = ac_freq();
    let ac_arg = format!("\"acFreq\":{freq}");
    let responses = serve(
        &server,
        &[
            // AC corners first (its history entry is entries[0] below).
            tool_call(
                1,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcac\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                     \"measure\":\"out\",{ac_arg},\"persist\":true}}"
                ),
            ),
            // The same sweep at the operating point measures the
            // source's DC value (0) through the divider: 0.
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"rcac\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                 \"measure\":\"out\"}",
            ),
            // Measuring the driven node itself reads the unit
            // phasor's magnitude: 1 at every corner.
            tool_call(
                3,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcac\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"in\",{ac_arg}}}"
                ),
            ),
            tool_call(
                4,
                "experiment.history",
                "{\"schematic\":\"rcac\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let body = structured(&responses[0]);
    let values = corner_values(body);
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = magnitude(r);
        assert!(
            (value - exact).abs() <= AC_BAND,
            "r={r} magnitude {value} vs analytic {exact}"
        );
    }
    // Persisted runs are single-frequency AC runs: the manifest
    // analysis is `ac`, and the persisted magnitude trace is the
    // one-point trace at acFreq ending at the measured magnitude.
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
        assert_eq!(stored.manifest().analysis, "ac");
        let signal = stored.signals().get("out|mag|").unwrap_or_else(|| {
            panic!(
                "persisted out magnitude signal: {:?}",
                stored.signals().keys().collect::<Vec<_>>()
            )
        });
        assert_eq!(signal.axis.len(), 1, "single-frequency trace: {signal:?}");
        assert!(
            (signal.axis[0] - freq).abs() <= 1e-9 * freq,
            "persisted axis {} vs acFreq {freq}",
            signal.axis[0]
        );
        assert_eq!(signal.values.len(), 1);
        // The JSON corner value carries six significant digits, so it
        // agrees with the persisted magnitude to ~1e-6, not bit-exactly.
        assert!(
            (signal.values[0] - values[index]).abs() <= 2e-6,
            "persisted magnitude {} vs corner value {}",
            signal.values[0],
            values[index]
        );
    }
    // The operating-point sweep is the legacy measure (0 at both
    // corners), clearly shifted from the AC magnitudes.
    let op_values = corner_values(structured(&responses[1]));
    for op in &op_values {
        assert!(op.abs() <= AC_BAND, "operating-point value {op} vs 0");
    }
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = magnitude(r);
        assert!(
            (value - exact).abs() <= AC_BAND && exact > 0.4,
            "ac magnitude {value} vs analytic {exact} (r={r})"
        );
    }
    // The driven node itself measures the unit phasor magnitude.
    let driven_values = corner_values(structured(&responses[2]));
    assert!(
        (driven_values[0] - 1.0).abs() <= AC_BAND,
        "driven-node magnitude {} vs analytic 1",
        driven_values[0]
    );
    // The recorded inputHash is the legacy descriptor extended with
    // `acFreq` LAST (no temperature/model/supply present here); the
    // absent-argument call hashes the legacy descriptor
    // byte-identically.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rcac",
        "rval",
        &["1k".to_string(), "2k".to_string()],
        "out",
    );
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"acFreq\":{}}}",
        icstudio_project::experiment_history_number(freq)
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
        "ac-extended descriptor: {expected}"
    );
    assert_eq!(
        entries[1].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&legacy).as_str()),
        "absent acFreq must keep the legacy descriptor: {legacy}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_and_yield_ac_spot_shift_vs_operating_point() {
    let root = rcac_project("mc-yield");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let exact = magnitude(1000.0);
    let ac_arg = format!("\"acFreq\":{}", ac_freq());
    let mc_args = |ac: bool| {
        let suffix = if ac {
            format!(",{ac_arg}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rcac\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}]{suffix}}}"
        )
    };
    let yield_args = |ac: bool| {
        let suffix = if ac {
            format!(",{ac_arg}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rcac\",\"measure\":\"out\",\"seed\":7,\"samples\":4,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}],\
             \"spec\":{{\"low\":{},\"high\":{}}}{suffix}}}",
            exact - 0.05,
            exact + 0.05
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
    // Every AC sample lands near the analytic magnitude at
    // rval ~= 1000 (stddev 10 ohms moves it by ~3.5e-3, far inside
    // the band); the operating-point samples measure 0, so the AC
    // shift is clear.
    let ac_samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(ac_samples.len(), 3);
    for sample in ac_samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - exact).abs() <= 0.02,
            "ac sample {value} vs analytic {exact}"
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
    // The spec window brackets the AC magnitude but not the
    // operating point, so AC yield is 1 and the legacy yield is 0.
    let ac_yield = structured(&responses[2]);
    assert_eq!(ac_yield.get("passing").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(
        ac_yield.get("yield").and_then(JsonValue::as_f64),
        Some(1.0),
        "{ac_yield:?}"
    );
    assert_eq!(
        ac_yield.get("failedMeasures").and_then(JsonValue::as_i64),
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
fn optimize_and_sensitivity_ac() {
    let root = rcac_project("opt-sens");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let ac_arg = format!("\"acFreq\":{}", ac_freq());
    // The magnitude at rval=2000 (1/sqrt(5) at this frequency) is
    // the optimize target; the start is rval=1000. The measured
    // magnitude decreases monotonically in rval on [500, 3000], so
    // the normalized-box minimizer converges to a finite near-zero
    // objective near 2000 ohms.
    let target = magnitude(2000.0);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"rcac\",\"measure\":\"out\",\"target\":{target},\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     {ac_arg},\"maxIterations\":250,\"tolerance\":1e-6}}"
                ),
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"rcac\",\"measure\":\"out\",\"parameters\":[\"rval\"],{ac_arg}}}"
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

    // Sensitivity at the nominal 1k: the magnitude falls as rval
    // rises, so the gradient is negative. The expected gradient is
    // the central finite difference of the in-test closed-form
    // magnitude at the engine's own perturbation
    // (`h = stepScale * 1e-6 * (1 + |x|)` with stepScale 1), so the
    // comparison is against the discrete oracle, not an estimated
    // derivative.
    let body = structured(&responses[1]);
    let nominal = body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .expect("nominal output");
    let exact = magnitude(1000.0);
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
    let exact_gradient = (magnitude(1000.0 + h_fd) - magnitude(1000.0 - h_fd)) / (2.0 * h_fd);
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
fn ac_freq_validation_is_32602_before_the_active_project_check_on_all_kinds() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    // Otherwise-valid argument objects per kind (the suffix is
    // appended before the closing brace).
    let bases: [(&str, &str); 5] = [
        (
            "experiment.corners",
            "{\"schematic\":\"rcac\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"",
        ),
        (
            "experiment.montecarlo",
            "{\"schematic\":\"rcac\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}]",
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"rcac\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}],\
             \"spec\":{\"low\":0.08,\"high\":0.12}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"rcac\",\"measure\":\"out\",\"target\":0.05,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"rcac\",\"measure\":\"out\",\"parameters\":[\"rval\"]",
        ),
    ];
    // (suffix, expected -32602 message fragments, forbidden fragments):
    // each invalid-value refusal (wrong-typed including null,
    // non-finite, at/below zero), the mutual exclusions vs every
    // prior mode naming both modes (driven wording first, mutual
    // before the acFreq value), and the precedence pins: a
    // driven-invalid value beats the AC mutual (validator order),
    // and an invalid Tran value beats the AC mutual (Tran stage
    // before the AC stage).
    let cases: &[(&str, &[&str], &[&str])] = &[
        (",\"acFreq\":\"159.15\"", &["'acFreq'"], &[]),
        (",\"acFreq\":null", &["'acFreq'"], &[]),
        (",\"acFreq\":true", &["'acFreq'"], &[]),
        (",\"acFreq\":1e999", &["'acFreq'"], &[]),
        (",\"acFreq\":0", &["'acFreq'", "positive"], &[]),
        (",\"acFreq\":-0", &["'acFreq'", "positive"], &[]),
        (",\"acFreq\":-159.15", &["'acFreq'", "positive"], &[]),
        (
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"acFreq\":159.15",
            &["'pssPeriod'/'acFreq'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11,\"acFreq\":159.15",
            &["'pssAutoPeriod'/'acFreq'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":3,\"acFreq\":159.15",
            &["'hbPeriod'/'acFreq'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5,\"acFreq\":159.15",
            &["'dcSource'/'acFreq'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"tranStop\":2e-4,\"tranStep\":1e-6,\"acFreq\":159.15",
            &["'tranStop'/'acFreq'", "mutually exclusive"],
            &[],
        ),
        (
            // An invalid acFreq value with a driven pair: the mutual
            // exclusion wins over the value.
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"acFreq\":0",
            &["'pssPeriod'/'acFreq'", "mutually exclusive"],
            &["'acFreq' 0"],
        ),
        (
            // A driven-invalid value beats the AC mutual exclusion
            // (validator order: driven pair first).
            ",\"pssPeriod\":0,\"pssTimeStep\":2e-6,\"acFreq\":159.15",
            &["'pssPeriod'"],
            &["mutually exclusive"],
        ),
        (
            // An invalid Tran value beats the AC mutual exclusion
            // (Tran values are validated before the AC stage).
            ",\"tranStop\":0,\"tranStep\":1e-6,\"acFreq\":159.15",
            &["'tranStop'", "positive"],
            &["mutually exclusive"],
        ),
        (
            // An unpaired Tran key beats the AC mutual exclusion
            // (the Tran pairing is an earlier stage).
            ",\"tranStop\":2e-4,\"acFreq\":159.15",
            &["'tranStop' requires 'tranStep'"],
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
        // A well-formed acFreq passes argument validation and
        // reaches the active-project check.
        id += 1;
        requests.push(tool_call(
            id,
            tool,
            &format!("{base},\"acFreq\":{}}}", ac_freq()),
        ));
        expectations.push((-32003, vec!["ICSTUDIO_ACTIVE_PROJECT"], vec![]));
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
fn saved_ac_run_equals_direct_and_mixed_refused() {
    let root = rcac_project("saved");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let ac_arg = format!("\"acFreq\":{}", ac_freq());
    let direct_args = format!(
        "{{\"schematic\":\"rcac\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{ac_arg},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"ac-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcac\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{ac_arg},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"ac-corners\"}"),
        ],
    );
    let direct = structured(&responses[0]).clone();
    let saved_run = structured(&responses[2]);
    assert_eq!(
        saved_run, &direct,
        "saved ac run differs from the direct ac call"
    );
    // The persisted run both calls produced is an `ac` manifest run.
    let run_id = saved_run
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "ac");

    // Mixed specs (driven + ac, autonomous + ac, HB + ac, DC + ac,
    // Tran + ac) are refused by name -- at save when the store
    // validator knows the argument (-32602), otherwise at run
    // (store open / synthesis, -32001). Accept either refusal
    // point, as for Tran.
    for (name, extra) in [
        (
            "ac-both-driven",
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6".to_string(),
        ),
        (
            "ac-both-auto",
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11".to_string(),
        ),
        (
            "ac-both-hb",
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":3".to_string(),
        ),
        (
            "ac-both-dc",
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5".to_string(),
        ),
        (
            "ac-both-tran",
            ",\"tranStop\":2e-4,\"tranStep\":1e-6".to_string(),
        ),
    ] {
        let both_spec = format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcac\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{ac_arg}{extra}}}}}"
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
                error_message(save_response).contains("acFreq")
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
                error_message(&responses[0]).contains("acFreq")
                    || error_message(&responses[0]).contains("mutually exclusive"),
                "{}",
                error_message(&responses[0])
            );
        }
    }

    // Hand-written spec files are refused at run time naming the
    // problem (validator at store open, or synthesis), before any
    // simulation: both modes together (driven + ac, Tran + ac) and
    // an invalid acFreq value.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    std::fs::write(
        experiments.join("ac-both-driven-handwritten.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcac\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{ac_arg},\
             \"pssPeriod\":1e-3,\"pssTimeStep\":2e-6}}}}"
        ),
    )
    .unwrap();
    std::fs::write(
        experiments.join("ac-both-tran-handwritten.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcac\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{ac_arg},\
             \"tranStop\":2e-4,\"tranStep\":1e-6}}}}"
        ),
    )
    .unwrap();
    std::fs::write(
        experiments.join("ac-invalid.json"),
        "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcac\",\"param\":\"rval\",\
         \"values\":[\"1k\"],\"measure\":\"out\",\"acFreq\":0}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                6,
                "experiment.run",
                "{\"name\":\"ac-both-driven-handwritten\"}",
            ),
            tool_call(
                7,
                "experiment.run",
                "{\"name\":\"ac-both-tran-handwritten\"}",
            ),
            tool_call(8, "experiment.run", "{\"name\":\"ac-invalid\"}"),
        ],
    );
    for (index, fragment) in [(0usize, "acFreq"), (1, "acFreq"), (2, "acFreq")] {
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
fn experiment_tools_list_the_ac_property_additively() {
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
        let property = properties
            .get("acFreq")
            .unwrap_or_else(|| panic!("{name} acFreq property"));
        assert_eq!(
            property.get("type").and_then(JsonValue::as_str),
            Some("number"),
            "{name} acFreq: {property:?}"
        );
        // The PSS/HB/DC/Tran properties are still listed beside the
        // new argument.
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
        assert!(!required.contains(&"acFreq"), "{name}: {required:?}");
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        assert!(description.contains("acFreq"), "{name}: {description}");
        assert!(
            description.contains("mutually exclusive"),
            "{name}: {description}"
        );
        assert!(
            description.contains("magnitude at acFreq"),
            "{name}: {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
