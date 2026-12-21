//! MCP `experiment.*` DC-sweep measure mode: the all-or-none optional
//! `dcSource`/`dcStart`/`dcStop`/`dcStep` quad (mutually exclusive
//! with either PSS pair and with the HB pair) switches every
//! measure/persist evaluation to a DC sweep of the named source and
//! measures the endpoint (final sweep sample) node voltage, on the
//! resistive-divider fixture whose endpoint at `dcStop` is analytic.
//! Covers the analytic corners endpoint (including the persisted
//! `dc` manifest and the history descriptor, plus the absent-quad
//! legacy descriptor), Monte Carlo/yield spot shifts versus the
//! operating point, an optimize run converging to a finite objective,
//! the sensitivity gradient sign/magnitude, the
//! missing/invalid/mutual-exclusion `-32602`-before-`-32003`
//! validation matrix, saved-quad synthesis equality with a direct
//! call plus mixed saved refusals, and the additive TOOLS schemas.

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
        "icstudio-mcp-experiment-dc-{label}-{}-{}",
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

/// The analytic DC endpoint at the final sweep sample (`dcStop = 2` V)
/// for the divider fixture: `V1` swept to 2 V through series `r` into
/// `r2val = 1k` to ground gives `2 * 1000 / (r + 1000)`.
fn analytic_endpoint(r: f64) -> f64 {
    2.0 * 1000.0 / (r + 1000.0)
}

/// The analytic derivative of [`analytic_endpoint`] with respect to
/// `r`: `-2 * 1000 / (r + 1000)^2`.
fn analytic_endpoint_derivative(r: f64) -> f64 {
    -2000.0 / (r + 1000.0).powi(2)
}

/// Band for the analytic DC endpoint assertions. Derivation: the
/// divider is linear, so the endpoint is exact up to the `GMIN =
/// 1e-12` shunt (~1e-9 V at these admittances) and the Moderate
/// Newton weighted stopping rule (reltol 1e-6, abstol/vntol 1e-9),
/// which bounds a value error by ~reltol * |value| (~1e-6 V here).
/// The asserted 1e-5 band keeps an order of magnitude of margin over
/// that bound while staying far tighter than any operating-point
/// confusion (the OP endpoints are 1/2 and 1/3 of the 1 V input).
const DC_BAND: f64 = 1e-5;

/// Stored divider schematic: `V1` (1 V) drives `in`; `R1` takes its
/// value from the declared parameter `rval` (default `1k`) and `R2`
/// from `r2val` (`1k`), dividing onto `out`. The DC quad sweeps `V1`
/// itself, so the endpoint moves with the swept source value.
fn divider() -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_parameter("r2val", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "r2val").unwrap(),
        )
        .unwrap()
}

fn divider_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "experiment-dc-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &divider()).unwrap();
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

const DC_QUAD: &str = "\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5";

#[test]
fn corners_dc_endpoint_matches_analytic_and_persists_dc_manifest() {
    let root = divider_project("corners");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // DC corners first (its history entry is entries[0] below).
            tool_call(
                1,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                     \"measure\":\"out\",{DC_QUAD},\"persist\":true}}"
                ),
            ),
            // The same sweep at the operating point measures the 1 V
            // input divider (1/2 and 1/3).
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                 \"measure\":\"out\"}",
            ),
            // Measuring the swept node itself reads the final swept
            // stimulus value (2 V) at every corner.
            tool_call(
                3,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"in\",{DC_QUAD}}}"
                ),
            ),
            tool_call(
                4,
                "experiment.history",
                "{\"schematic\":\"divider\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let body = structured(&responses[0]);
    let values = corner_values(body);
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = analytic_endpoint(r);
        assert!(
            (value - exact).abs() <= DC_BAND,
            "r={r} endpoint {value} vs analytic {exact}"
        );
    }
    // Persisted runs are DC sweeps: the manifest analysis is `dc`, and
    // the persisted trace ends at the final sweep sample (dcStop = 2)
    // with the measured endpoint.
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
        assert_eq!(stored.manifest().analysis, "dc");
        let signal = stored.signals().get("out").unwrap_or_else(|| {
            panic!(
                "persisted out signal: {:?}",
                stored.signals().keys().collect::<Vec<_>>()
            )
        });
        let axis_end = *signal.axis.last().expect("persisted trace axis");
        assert!(
            (axis_end - 2.0).abs() <= 1e-12,
            "persisted axis end {axis_end} vs dcStop 2"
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
    // The operating-point sweep is the legacy measure (1/2, 1/3 at the
    // 1 V input), clearly shifted from the DC endpoints.
    let op_values = corner_values(structured(&responses[1]));
    for (op, r) in op_values.iter().zip([1000.0, 2000.0]) {
        let exact_op = 1000.0 / (r + 1000.0);
        assert!(
            (op - exact_op).abs() <= DC_BAND,
            "operating-point value {op} vs analytic {exact_op}"
        );
        let dc = analytic_endpoint(r);
        assert!((dc - op).abs() > 0.05, "dc {dc} vs op {op}");
    }
    // The swept node itself measures the final stimulus value, 2 V.
    let swept_values = corner_values(structured(&responses[2]));
    assert!(
        (swept_values[0] - 2.0).abs() <= DC_BAND,
        "swept-node endpoint {} vs 2",
        swept_values[0]
    );
    // The recorded inputHash is the legacy descriptor extended with the
    // DC quad LAST (no temperature/model/supply present here); the
    // absent-quad call hashes the legacy descriptor byte-identically.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "divider",
        "rval",
        &["1k".to_string(), "2k".to_string()],
        "out",
    );
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"dcSource\":\"V1\",\"dcStart\":{},\"dcStop\":{},\"dcStep\":{}}}",
        icstudio_project::experiment_history_number(0.0),
        icstudio_project::experiment_history_number(2.0),
        icstudio_project::experiment_history_number(0.5)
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
        "dc-extended descriptor: {expected}"
    );
    assert_eq!(
        entries[1].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&legacy).as_str()),
        "absent quad must keep the legacy descriptor: {legacy}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_and_yield_dc_spot_shift_vs_operating_point() {
    let root = divider_project("mc-yield");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let exact = analytic_endpoint(1000.0);
    let mc_args = |dc: bool| {
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}]{} }}",
            if dc { format!(",{DC_QUAD}") } else { String::new() }
        )
        .replace("} }", "}}")
    };
    let yield_args = |dc: bool| {
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":7,\"samples\":4,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}],\
             \"spec\":{{\"low\":0.98,\"high\":1.02}}{} }}",
            if dc { format!(",{DC_QUAD}") } else { String::new() }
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
    // Every DC sample lands near the analytic endpoint at rval ~= 1000
    // (stddev 10 ohms moves the endpoint by ~5e-6, far inside the
    // band); the operating-point samples measure 1/2, so the DC shift
    // is clear.
    let dc_samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(dc_samples.len(), 3);
    for sample in dc_samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - exact).abs() <= 0.02,
            "dc sample {value} vs analytic {exact}"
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
    assert!((op_first - 0.5).abs() <= 0.02, "op sample {op_first}");
    // The spec window brackets the DC endpoint but not the operating
    // point, so DC yield is 1 and the legacy yield is 0.
    let dc_yield = structured(&responses[2]);
    assert_eq!(dc_yield.get("passing").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(
        dc_yield.get("yield").and_then(JsonValue::as_f64),
        Some(1.0),
        "{dc_yield:?}"
    );
    assert_eq!(
        dc_yield.get("failedMeasures").and_then(JsonValue::as_i64),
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
fn optimize_and_sensitivity_dc() {
    let root = divider_project("opt-sens");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // The endpoint at rval=2000 (with V1 swept to 2 V) is the
    // optimize target; the start is rval=1000. The measured DC
    // endpoint decreases monotonically in rval, so the normalized-box
    // minimizer converges to a finite near-zero objective near
    // 2000 ohms.
    let target = analytic_endpoint(2000.0);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":{target},\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     \"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5,\
                     \"maxIterations\":250,\"tolerance\":1e-6}}"
                ),
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\"],{DC_QUAD}}}"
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

    // Sensitivity at the nominal 1k: the endpoint falls as rval rises
    // (less of the divider reaches `out`), so the gradient is
    // negative and matches the analytic derivative; the relative
    // sensitivity is near -1/2.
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
    assert!(gradient < 0.0, "gradient sign: {gradient}");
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
fn dc_quad_validation_is_32602_before_the_active_project_check_on_all_kinds() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    // Otherwise-valid argument objects per kind (the suffix is
    // appended before the closing brace).
    let bases: [(&str, &str); 5] = [
        (
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"",
        ),
        (
            "experiment.montecarlo",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}]",
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}],\
             \"spec\":{\"low\":0.98,\"high\":1.02}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.6667,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\"]",
        ),
    ];
    // (suffix, expected -32602 message fragments, forbidden fragments):
    // each missing-key grouping naming the first present and first
    // missing key, each field's invalid-value refusal, the DC sweep
    // progression/count bounds, the PSS/HB mutual exclusions naming
    // both quads/pairs (driven wording first, mutual before grouping),
    // an unpaired HB key beating the DC mutual (HB stage first), and
    // a driven-invalid value beating the DC mutual (validator order).
    let cases: [(&str, &[&str], &[&str]); 21] = [
        (
            ",\"dcSource\":\"V1\"",
            &["'dcSource' requires 'dcStart'", "must be given together"],
            &[],
        ),
        (",\"dcStart\":0", &["'dcStart' requires 'dcSource'"], &[]),
        (",\"dcStop\":2", &["'dcStop' requires 'dcSource'"], &[]),
        (",\"dcStep\":0.5", &["'dcStep' requires 'dcSource'"], &[]),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2",
            &["'dcSource' requires 'dcStep'"],
            &[],
        ),
        (
            ",\"dcSource\":5,\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5",
            &["'dcSource' must be a string"],
            &[],
        ),
        (
            ",\"dcSource\":\"\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5",
            &["'dcSource'", "non-empty string"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":\"0\",\"dcStop\":2,\"dcStep\":0.5",
            &["'dcStart'"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":null,\"dcStop\":2,\"dcStep\":0.5",
            &["'dcStart'"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":1e999,\"dcStop\":2,\"dcStep\":0.5",
            &["'dcStart'"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":\"2\",\"dcStep\":0.5",
            &["'dcStop'"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0",
            &["'dcStep'", "positive"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":-0.5",
            &["'dcStep'", "positive"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":2,\"dcStop\":0,\"dcStep\":0.5",
            &["'dcStop'", "greater than or equal to 'dcStart'"],
            &[],
        ),
        (
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":20000,\"dcStep\":1",
            &["10000 points"],
            &[],
        ),
        (
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\
             \"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5",
            &["'pssPeriod'/'dcSource'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11,\
             \"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5",
            &["'pssAutoPeriod'/'dcSource'", "mutually exclusive"],
            &[],
        ),
        (
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":3,\
             \"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5",
            &["'hbPeriod'/'dcSource'", "mutually exclusive"],
            &[],
        ),
        (
            // A partial DC quad with a driven pair: the mutual
            // exclusion wins over the all-or-none grouping.
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"dcSource\":\"V1\"",
            &["'pssPeriod'/'dcSource'", "mutually exclusive"],
            &["requires 'dcStart'"],
        ),
        (
            // An unpaired HB key: the HB pairing (earlier stage) wins
            // over the DC mutual exclusion.
            ",\"hbPeriod\":1e-3,\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5",
            &["'hbPeriod' requires 'hbHarmonics'"],
            &["mutually exclusive"],
        ),
        (
            // A driven-invalid value beats the DC mutual exclusion
            // (validator order: driven pair first).
            ",\"pssPeriod\":0,\"pssTimeStep\":2e-6,\
             \"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5",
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
        // A well-formed DC quad passes argument validation and
        // reaches the active-project check.
        id += 1;
        requests.push(tool_call(id, tool, &format!("{base},{DC_QUAD}}}")));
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
fn saved_dc_run_equals_direct_and_mixed_refused() {
    let root = divider_project("saved");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_args = format!(
        "{{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{DC_QUAD},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"dc-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{DC_QUAD},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"dc-corners\"}"),
        ],
    );
    let direct = structured(&responses[0]).clone();
    let saved_run = structured(&responses[2]);
    assert_eq!(
        saved_run, &direct,
        "saved DC run differs from the direct DC call"
    );
    // The persisted run both calls produced is a `dc` manifest run.
    let run_id = saved_run
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "dc");

    // Mixed specs (driven + DC, autonomous + DC, HB + DC) and a
    // partial quad are refused by name -- at save when the store
    // validator knows the quad (-32602), otherwise at run (store open
    // / synthesis, -32001). Accept either refusal point, as for PSS.
    for (name, extra) in [
        (
            "dc-both-driven",
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6".to_string(),
        ),
        (
            "dc-both-auto",
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11".to_string(),
        ),
        (
            "dc-both-hb",
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":3".to_string(),
        ),
    ] {
        let both_spec = format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{DC_QUAD}{extra}}}}}"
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
                error_message(save_response).contains("dcSource")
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
                error_message(&responses[0]).contains("dcSource")
                    || error_message(&responses[0]).contains("mutually exclusive"),
                "{}",
                error_message(&responses[0])
            );
        }
    }

    // Hand-written spec files are refused at run time naming the
    // problem (validator at store open, or synthesis), before any
    // simulation: both modes together (driven + DC, HB + DC) and a
    // partial quad.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    std::fs::write(
        experiments.join("dc-both-driven-handwritten.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{DC_QUAD},\
             \"pssPeriod\":1e-3,\"pssTimeStep\":2e-6}}}}"
        ),
    )
    .unwrap();
    std::fs::write(
        experiments.join("dc-both-hb-handwritten.json"),
        format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{DC_QUAD},\
             \"hbPeriod\":1e-3,\"hbHarmonics\":3}}}}"
        ),
    )
    .unwrap();
    std::fs::write(
        experiments.join("dc-partial.json"),
        "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"divider\",\"param\":\"rval\",\
         \"values\":[\"1k\"],\"measure\":\"out\",\"dcSource\":\"V1\",\"dcStart\":0}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                6,
                "experiment.run",
                "{\"name\":\"dc-both-driven-handwritten\"}",
            ),
            tool_call(7, "experiment.run", "{\"name\":\"dc-both-hb-handwritten\"}"),
            tool_call(8, "experiment.run", "{\"name\":\"dc-partial\"}"),
        ],
    );
    for (index, fragment) in [(0usize, "dcSource"), (1, "dcSource"), (2, "dcStop")] {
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
fn experiment_tools_list_the_dc_properties_additively() {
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
            ("dcSource", "string"),
            ("dcStart", "number"),
            ("dcStop", "number"),
            ("dcStep", "number"),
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
        // The PSS/HB properties are still listed beside the new quad.
        for field in [
            "pssPeriod",
            "pssTimeStep",
            "pssAutoPeriod",
            "pssAutoTimeStep",
            "hbPeriod",
            "hbHarmonics",
        ] {
            assert!(
                properties.get(field).is_some(),
                "{name} PSS/HB {field} property missing"
            );
        }
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        for field in ["dcSource", "dcStart", "dcStop", "dcStep"] {
            assert!(!required.contains(&field), "{name}: {required:?}");
        }
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        assert!(description.contains("dcSource"), "{name}: {description}");
        assert!(description.contains("dcStep"), "{name}: {description}");
        assert!(
            description.contains("mutually exclusive"),
            "{name}: {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
