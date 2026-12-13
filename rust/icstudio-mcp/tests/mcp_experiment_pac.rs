//! MCP `experiment.*` PAC measure mode: the optional
//! `pacPeriod`/`pacHarmonics`/`pacStartFrequency`/`pacStopFrequency`/`pacPoints`
//! group (all five required together, with the optional
//! `pacInputSource`; mutually exclusive with either PSS pair, with
//! the HB pair, with the DC quad, with the Tran pair, with `acFreq`,
//! and with `noiseFreq`) switches every measure/persist evaluation
//! to a periodic-AC analysis and measures the `k = 0` sideband
//! magnitude at the measure node at the first input frequency
//! (`pacStartFrequency`), on the analytic sine-RC fixture. Covers
//! the analytic corners magnitude (including the persisted `pac`
//! manifest and the history descriptor, plus the absent-argument
//! legacy descriptor), Monte Carlo/yield spot shifts versus the
//! operating point, an optimize run converging to a finite
//! objective, the sensitivity gradient sign/magnitude, the
//! invalid/mutual-exclusion/grouping `-32602`-before-`-32003`
//! validation matrix, `pacInputSource` resolution (typed instance,
//! bound name, omitted == explicit, unknown named), saved-PAC
//! synthesis equality with a direct call plus mixed saved refusals,
//! and the additive TOOLS schemas.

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
        "icstudio-mcp-experiment-pac-{label}-{}-{}",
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

/// The analytic `k = 0` output magnitude of the probe-driven RC
/// network at `frequency` (Hz) with series resistance `r` (ohms)
/// into 1 uF: the unit probe phasor sets the `in` node small-signal
/// voltage to 1, so `|V(out)| = 1 / sqrt(1 + (omega*r*C)^2)` (the
/// `mcp_simulate_pac` derivation). The measure is this value at the
/// first input frequency (`pacStartFrequency` = 300 Hz below).
fn analytic_out_magnitude(frequency: f64, resistance: f64) -> f64 {
    let omega_tau = 2.0 * std::f64::consts::PI * frequency * resistance * 1e-6;
    1.0 / (1.0 + omega_tau * omega_tau).sqrt()
}

const PAC_START: f64 = 300.0;
const PAC_STOP: f64 = 1700.0;

/// Relative band for the analytic magnitude assertions (the linear
/// circuit's `k = 0` block is exact up to the `GMIN` shunt and the
/// six-significant-digit rendering; 1e-4 keeps orders of magnitude
/// of margin while staying far tighter than any confusion with the
/// operating-point measure, which is 0 here).
const PAC_REL_BAND: f64 = 1e-4;

fn rel_close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= PAC_REL_BAND * expected.abs()
}

/// The five required PAC arguments (no input source), as a JSON
/// fragment body (no leading comma).
const PAC5: &str = "\"pacPeriod\":1e-3,\"pacHarmonics\":3,\
    \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2";

/// The PAC argument fragment with a JSON-quoted input source.
fn pac_fragment(input_source_json: &str) -> String {
    format!(
        "\"pacPeriod\":1e-3,\"pacHarmonics\":3,\"pacInputSource\":{input_source_json},\
         \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2"
    )
}

/// Sine-RC schematic with a distinct zero-volt probe source in
/// series between the LO node and the RC input: `APROBE` (bound as
/// `V_APROBE`) is added first so it is also the first independent
/// source the core default selects, `ZLO` is the 1 kHz sine LO
/// (period 1e-3, matching `pacPeriod`), `R1` takes the declared
/// parameter `rval` (default `1k`), and `C1` is 1 uF to ground.
/// Mirrors the `mcp_simulate_pac` fixture.
fn rcpac() -> Schematic {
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

fn rcpac_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "experiment-pac-demo",
        icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rcpac()).unwrap();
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
fn corners_pac_k0_matches_rc_at_start_and_persists_pac_manifest() {
    let root = rcpac_project("corners");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // PAC corners first (its history entry is entries[0] below).
            tool_call(
                1,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                     \"measure\":\"out\",{PAC5},\"persist\":true}}"
                ),
            ),
            // The same sweep at the operating point measures 0: the
            // probe and LO sources both carry no DC component.
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                 \"measure\":\"out\"}",
            ),
            // Measuring the probe-driven node itself reads the unit
            // probe phasor magnitude, 1, at the first frequency.
            tool_call(
                3,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"in\",{}}}",
                    pac_fragment("\"APROBE\"")
                ),
            ),
            // Explicit empty pacInputSource: same descriptor (and run)
            // as the omitted source (entries[3] hashes as entries[0]).
            tool_call(
                4,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                     \"measure\":\"out\",{}}}",
                    pac_fragment("\"\"")
                ),
            ),
            tool_call(
                5,
                "experiment.history",
                "{\"schematic\":\"rcpac\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let body = structured(&responses[0]);
    let values = corner_values(body);
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = analytic_out_magnitude(PAC_START, r);
        assert!(
            rel_close(*value, exact),
            "r={r} k0 magnitude {value} vs analytic {exact} at {PAC_START} Hz"
        );
    }
    // Persisted runs are PAC runs: the manifest analysis is `pac`
    // and the persisted `out|sb+0|mag|` signal carries the full
    // input-frequency axis, whose first sample is the measure.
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
        assert_eq!(stored.manifest().analysis, "pac");
        let carrier = stored.signals().get("out|sb+0|mag|").unwrap_or_else(|| {
            panic!(
                "persisted k0 signal: {:?}",
                stored.signals().keys().collect::<Vec<_>>()
            )
        });
        assert_eq!(carrier.unit, "V", "persisted k0 unit: {carrier:?}");
        assert_eq!(carrier.axis, vec![PAC_START, PAC_STOP]);
        assert_eq!(carrier.values.len(), 2);
        for (value, frequency) in carrier.values.iter().zip([PAC_START, PAC_STOP]) {
            let exact = analytic_out_magnitude(frequency, r);
            assert!(
                rel_close(*value, exact),
                "persisted k0 {value} vs analytic {exact} at {frequency} Hz (r={r})"
            );
        }
        // LTI circuit: every k != 0 sideband vanishes.
        let sideband = stored
            .signals()
            .get("out|sb+1|mag|")
            .expect("persisted k=+1 sideband signal");
        for value in &sideband.values {
            assert!(
                value.abs() <= 1e-9,
                "LTI sideband must vanish, got {value:e}"
            );
        }
    }
    // The operating-point sweep measures 0 at both corners.
    let op_values = corner_values(structured(&responses[1]));
    for op in &op_values {
        assert!(op.abs() <= 1e-12, "operating-point value {op} vs 0");
    }
    // The probe-driven node itself measures the unit phasor.
    let driven_values = corner_values(structured(&responses[2]));
    assert!(
        rel_close(driven_values[0], 1.0),
        "driven-node k0 magnitude {} vs analytic 1",
        driven_values[0]
    );
    // History descriptors: the PAC group appends LAST, in
    // pacPeriod/pacHarmonics/[pacInputSource]/pacStartFrequency/
    // pacStopFrequency/pacPoints order; the explicit-empty source
    // hashes identically to the omitted one (no member), and the
    // absent-argument call hashes the legacy descriptor
    // byte-identically.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rcpac",
        "rval",
        &["1k".to_string(), "2k".to_string()],
        "out",
    );
    let num = icstudio_project::experiment_history_number;
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"pacPeriod\":{},\"pacHarmonics\":3,\"pacStartFrequency\":{},\
         \"pacStopFrequency\":{},\"pacPoints\":2}}",
        num(1e-3),
        num(PAC_START),
        num(PAC_STOP)
    ));
    let expected_hash = icstudio_project::experiment_history_input_hash(&expected);
    // The typed call (entries[2]) sweeps only ["1k"] at `in`; build
    // its legacy base accordingly.
    let legacy_typed = icstudio_project::experiment_history_corners_descriptor(
        "rcpac",
        "rval",
        &["1k".to_string()],
        "in",
    );
    let mut expected_typed = legacy_typed.trim_end_matches('}').to_string();
    expected_typed.push_str(&format!(
        ",\"pacPeriod\":{},\"pacHarmonics\":3,\"pacInputSource\":\"APROBE\",\
         \"pacStartFrequency\":{},\"pacStopFrequency\":{},\"pacPoints\":2}}",
        num(1e-3),
        num(PAC_START),
        num(PAC_STOP)
    ));
    let expected_typed_hash = icstudio_project::experiment_history_input_hash(&expected_typed);
    let entries = structured(&responses[4])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 4);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(expected_hash.as_str()),
        "pac-extended descriptor: {expected}"
    );
    assert_eq!(
        entries[1].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&legacy).as_str()),
        "absent PAC group must keep the legacy descriptor: {legacy}"
    );
    assert_eq!(
        entries[2].get("inputHash").and_then(JsonValue::as_str),
        Some(expected_typed_hash.as_str()),
        "typed-source descriptor: {expected_typed}"
    );
    assert_eq!(
        entries[3].get("inputHash").and_then(JsonValue::as_str),
        Some(expected_hash.as_str()),
        "explicit-empty pacInputSource must hash as omitted: {expected}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pac_input_source_resolution_typed_bound_omitted_and_unknown() {
    let root = rcpac_project("source");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let corners = |source_fragment: &str| {
        format!(
            "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",{source_fragment},\"persist\":true}}"
        )
    };
    let pac_no_source = format!(
        "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
         \"measure\":\"out\",{PAC5},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            // Typed schematic instance name.
            tool_call(
                1,
                "experiment.corners",
                &corners(&pac_fragment("\"APROBE\"")),
            ),
            // Already-bound element name.
            tool_call(
                2,
                "experiment.corners",
                &corners(&pac_fragment("\"V_APROBE\"")),
            ),
            // Omitted, explicit empty, and whitespace-only all select
            // the core default first independent source.
            tool_call(3, "experiment.corners", &pac_no_source),
            tool_call(4, "experiment.corners", &corners(&pac_fragment("\"\""))),
            tool_call(5, "experiment.corners", &corners(&pac_fragment("\"   \""))),
            // An unknown source is a named per-corner error.
            tool_call(6, "experiment.corners", &corners(&pac_fragment("\"NOPE\""))),
        ],
    );
    let exact = analytic_out_magnitude(PAC_START, 1000.0);
    let mut run_ids = Vec::new();
    for response in &responses[..5] {
        let body = structured(response);
        let values = corner_values(body);
        assert!(
            rel_close(values[0], exact),
            "k0 magnitude {} vs analytic {exact} ({body:?})",
            values[0]
        );
        let persisted = body
            .get("persistedRuns")
            .and_then(JsonValue::as_array)
            .expect("persistedRuns array");
        run_ids.push(persisted[0].as_str().expect("persisted run id").to_string());
    }
    // Typed instance, bound name, omitted, explicit empty, and
    // whitespace-only all resolve to the same bound probe source, so
    // they are the same run (the omitted==explicit contract).
    for run_id in &run_ids[1..] {
        assert_eq!(
            run_id, &run_ids[0],
            "resolved PAC runs must share one run id: {run_ids:?}"
        );
    }
    // The unknown source surfaces verbatim in the corner error slot.
    let body = structured(&responses[5]);
    let corners_array = body
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    let error = corners_array[0]
        .get("error")
        .and_then(JsonValue::as_str)
        .unwrap_or_else(|| panic!("corner error expected: {body:?}"));
    assert!(
        error.contains("unknown independent source 'NOPE'"),
        "corner error: {error}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_and_yield_pac_spot_shift_vs_operating_point() {
    let root = rcpac_project("mc-yield");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let exact = analytic_out_magnitude(PAC_START, 1000.0);
    let mc_args = |pac: bool| {
        let suffix = if pac {
            format!(",{PAC5}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rcpac\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}]{suffix}}}"
        )
    };
    let yield_args = |pac: bool| {
        let suffix = if pac {
            format!(",{PAC5}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rcpac\",\"measure\":\"out\",\"seed\":7,\"samples\":4,\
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
    // Every PAC sample lands within a few percent of the analytic
    // magnitude at rval ~= 1000 (stddev 10 ohms moves it by <1%);
    // the operating-point samples measure 0, so the shift is clear.
    let pac_samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(pac_samples.len(), 3);
    for sample in pac_samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - exact).abs() <= 0.05 * exact,
            "pac sample {value} vs analytic {exact}"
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
    // The spec window brackets the PAC magnitude but not the
    // operating point, so PAC yield is 1 and the legacy yield is 0.
    let pac_yield = structured(&responses[2]);
    assert_eq!(
        pac_yield.get("passing").and_then(JsonValue::as_i64),
        Some(4)
    );
    assert_eq!(
        pac_yield.get("yield").and_then(JsonValue::as_f64),
        Some(1.0),
        "{pac_yield:?}"
    );
    assert_eq!(
        pac_yield.get("failedMeasures").and_then(JsonValue::as_i64),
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
fn optimize_and_sensitivity_pac() {
    let root = rcpac_project("opt-sens");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // The magnitude at rval=2000 is the optimize target; the start is
    // rval=1000. The magnitude decreases monotonically in rval at
    // the start frequency, so the search moves toward 2000.
    let target = analytic_out_magnitude(PAC_START, 2000.0);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"rcpac\",\"measure\":\"out\",\"target\":{target},\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     {PAC5},\"maxIterations\":250,\"tolerance\":1e-6}}"
                ),
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"rcpac\",\"measure\":\"out\",\"parameters\":[\"rval\"],{PAC5}}}"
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
    let start_residual = analytic_out_magnitude(PAC_START, 1000.0) - target;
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

    // Sensitivity at the nominal 1k: the magnitude falls as rval
    // rises (omega*R*C = 1.885 at 300 Hz), so the gradient is
    // negative. The expected gradient is the central finite
    // difference of the in-test closed-form magnitude at the
    // engine's own perturbation (`h = stepScale * 1e-6 * (1 + |x|)`
    // with stepScale 1), so the comparison is against the discrete
    // oracle, not an estimated derivative.
    let body = structured(&responses[1]);
    let nominal = body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("nominal output: {body:?}"));
    let exact = analytic_out_magnitude(PAC_START, 1000.0);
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
    let exact_gradient = (analytic_out_magnitude(PAC_START, 1000.0 + h_fd)
        - analytic_out_magnitude(PAC_START, 1000.0 - h_fd))
        / (2.0 * h_fd);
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
fn pac_validation_is_32602_before_the_active_project_check_on_all_kinds() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    // Otherwise-valid argument objects per kind (the suffix is
    // appended before the closing brace).
    let bases: [(&str, &str); 5] = [
        (
            "experiment.corners",
            "{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"",
        ),
        (
            "experiment.montecarlo",
            "{\"schematic\":\"rcpac\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}]",
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"rcpac\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}],\
             \"spec\":{\"low\":0.2,\"high\":0.6}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"rcpac\",\"measure\":\"out\",\"target\":0.25,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"rcpac\",\"measure\":\"out\",\"parameters\":[\"rval\"]",
        ),
    ];
    let pac_with = |period: &str, harmonics: &str, start: &str, stop: &str, points: &str| {
        format!(
            ",\"pacPeriod\":{period},\"pacHarmonics\":{harmonics},\
             \"pacStartFrequency\":{start},\"pacStopFrequency\":{stop},\"pacPoints\":{points}"
        )
    };
    let full = pac_with("1e-3", "3", "300", "1700", "2");
    // (suffix, expected -32602 message fragments, forbidden fragments):
    // the mutual exclusions vs every prior mode (driven wording
    // first, mutual before grouping and values, pacInputSource alone
    // counting as PAC presence), the five-key grouping (first
    // present requires first missing; pacInputSource alone names
    // itself), every value refusal (wrong-typed including null,
    // non-finite, non-positive, non-integer, out of range, and the
    // stop<start progression), and the precedence pins (an invalid
    // driven value beats the PAC mutual, an invalid noiseFreq value
    // beats the PAC mutual, the grouping beats the PAC values, and
    // the pacInputSource type beats the progression).
    let mut cases: Vec<(String, Vec<&str>, Vec<&str>)> = vec![
        (
            format!(",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6{full}"),
            vec!["'pssPeriod'/'pacPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11{full}"),
            vec!["'pssAutoPeriod'/'pacPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"hbPeriod\":1e-3,\"hbHarmonics\":3{full}"),
            vec!["'hbPeriod'/'pacPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5{full}"),
            vec!["'dcSource'/'pacPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"tranStop\":2e-4,\"tranStep\":1e-6{full}"),
            vec!["'tranStop'/'pacPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"acFreq\":300{full}"),
            vec!["'acFreq'/'pacPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"noiseFreq\":300{full}"),
            vec!["'noiseFreq'/'pacPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            // pacInputSource alone still counts as PAC presence for
            // the mutual exclusions (before the grouping).
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"pacInputSource\":\"APROBE\"".to_string(),
            vec!["'pssPeriod'/'pacPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            ",\"noiseFreq\":300,\"pacInputSource\":\"APROBE\"".to_string(),
            vec!["'noiseFreq'/'pacPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            // Grouping: first present requires first missing.
            ",\"pacPeriod\":1e-3".to_string(),
            vec!["'pacPeriod' requires 'pacHarmonics'"],
            vec![],
        ),
        (
            ",\"pacPeriod\":1e-3,\"pacHarmonics\":3".to_string(),
            vec!["'pacPeriod' requires 'pacStartFrequency'"],
            vec![],
        ),
        (
            ",\"pacPeriod\":1e-3,\"pacHarmonics\":3,\"pacStartFrequency\":300,\
             \"pacStopFrequency\":1700"
                .to_string(),
            vec!["'pacPeriod' requires 'pacPoints'"],
            vec![],
        ),
        (
            ",\"pacPoints\":2".to_string(),
            vec!["'pacPoints' requires 'pacPeriod'"],
            vec![],
        ),
        (
            // pacInputSource alone: grouping-refused, naming itself
            // against the first missing required key.
            ",\"pacInputSource\":\"APROBE\"".to_string(),
            vec!["'pacInputSource' requires 'pacPeriod'"],
            vec![],
        ),
        (
            ",\"pacInputSource\":\"APROBE\",\"pacPeriod\":1e-3".to_string(),
            vec!["'pacPeriod' requires 'pacHarmonics'"],
            vec![],
        ),
        (
            // The grouping wins over the PAC values.
            ",\"pacPeriod\":0".to_string(),
            vec!["'pacPeriod' requires 'pacHarmonics'"],
            vec!["invalid 'pacPeriod'"],
        ),
        (
            // A driven-invalid value beats the PAC mutual exclusion
            // (validator order: driven pair first).
            format!(",\"pssPeriod\":0,\"pssTimeStep\":2e-6{full}"),
            vec!["'pssPeriod'"],
            vec!["mutually exclusive"],
        ),
        (
            // An invalid noiseFreq value beats the PAC mutual
            // exclusion (the Noise stage runs before the PAC stage).
            format!(",\"noiseFreq\":0{full}"),
            vec!["'noiseFreq'", "positive"],
            vec!["pacPeriod"],
        ),
        (
            // An invalid PAC value with a valid noiseFreq: the PAC
            // mutual exclusion wins over the PAC values.
            format!(
                ",\"noiseFreq\":300{}",
                pac_with("0", "3", "300", "1700", "2")
            ),
            vec!["'noiseFreq'/'pacPeriod'", "mutually exclusive"],
            vec!["invalid 'pacPeriod'"],
        ),
    ];
    // Value refusals on an otherwise well-formed PAC group.
    let value_cases: Vec<(String, Vec<&str>)> = vec![
        (
            pac_with("\"1ms\"", "3", "300", "1700", "2"),
            vec!["'pacPeriod'"],
        ),
        (
            pac_with("null", "3", "300", "1700", "2"),
            vec!["'pacPeriod'"],
        ),
        (
            pac_with("1e999", "3", "300", "1700", "2"),
            vec!["'pacPeriod'"],
        ),
        (
            pac_with("0", "3", "300", "1700", "2"),
            vec!["'pacPeriod'", "positive"],
        ),
        (
            pac_with("-1e-3", "3", "300", "1700", "2"),
            vec!["'pacPeriod'", "positive"],
        ),
        (
            pac_with("1e-3", "0", "300", "1700", "2"),
            vec!["'pacHarmonics'", "between 1 and 10"],
        ),
        (
            pac_with("1e-3", "11", "300", "1700", "2"),
            vec!["'pacHarmonics'", "between 1 and 10"],
        ),
        (
            pac_with("1e-3", "1.5", "300", "1700", "2"),
            vec!["'pacHarmonics'", "must be an integer between 1 and 10"],
        ),
        (
            pac_with("1e-3", "\"3\"", "300", "1700", "2"),
            vec!["'pacHarmonics'", "must be an integer between 1 and 10"],
        ),
        (
            pac_with("1e-3", "null", "300", "1700", "2"),
            vec!["'pacHarmonics'", "must be an integer between 1 and 10"],
        ),
        (
            pac_with("1e-3", "3", "0", "1700", "2"),
            vec!["'pacStartFrequency'", "positive"],
        ),
        (
            pac_with("1e-3", "3", "\"300\"", "1700", "2"),
            vec!["'pacStartFrequency'"],
        ),
        (
            pac_with("1e-3", "3", "300", "-1700", "2"),
            vec!["'pacStopFrequency'", "positive"],
        ),
        (
            pac_with("1e-3", "3", "300", "null", "2"),
            vec!["'pacStopFrequency'"],
        ),
        (
            pac_with("1e-3", "3", "300", "1700", "0"),
            vec!["'pacPoints'", "between 1 and 64"],
        ),
        (
            pac_with("1e-3", "3", "300", "1700", "65"),
            vec!["'pacPoints'", "between 1 and 64"],
        ),
        (
            pac_with("1e-3", "3", "300", "1700", "1.5"),
            vec!["'pacPoints'", "must be an integer between 1 and 64"],
        ),
        (
            pac_with("1e-3", "3", "300", "1700", "\"2\""),
            vec!["'pacPoints'", "must be an integer between 1 and 64"],
        ),
        (
            // stop < start: the progression bound, validator wording.
            pac_with("1e-3", "3", "1700", "300", "2"),
            vec![
                "'pacStopFrequency' must be greater than or equal to \
                 'pacStartFrequency'",
            ],
        ),
    ];
    for (suffix, fragments) in value_cases {
        cases.push((suffix, fragments, vec![]));
    }
    cases.push((
        format!("{full},\"pacInputSource\":42"),
        vec!["'pacInputSource' must be a string"],
        vec![],
    ));
    cases.push((
        format!("{full},\"pacInputSource\":null"),
        vec!["'pacInputSource' must be a string"],
        vec![],
    ));
    cases.push((
        // The pacInputSource type wins over the progression bound
        // (validator value order).
        format!(
            "{},\"pacInputSource\":42",
            pac_with("1e-3", "3", "1700", "300", "2")
        ),
        vec!["'pacInputSource' must be a string"],
        vec!["greater than or equal"],
    ));

    let mut requests = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    let mut id = 0u64;
    for (tool, base) in &bases {
        for (suffix, fragments, forbidden) in &cases {
            id += 1;
            requests.push(tool_call(id, tool, &format!("{base}{suffix}}}")));
            expectations.push((-32602, fragments.clone(), forbidden.clone()));
        }
        // Well-formed PAC groups (source omitted, empty, whitespace,
        // and typed) pass argument validation and reach the
        // active-project check.
        for suffix in [
            full.clone(),
            format!("{full},\"pacInputSource\":\"APROBE\""),
            format!("{full},\"pacInputSource\":\"\""),
            format!("{full},\"pacInputSource\":\"   \""),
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
fn saved_pac_run_equals_direct_and_mixed_refused() {
    let root = rcpac_project("saved");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_args = format!(
        "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{PAC5},\"persist\":true}}"
    );
    let typed_args = format!(
        "{{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{},\"persist\":true}}",
        pac_fragment("\"APROBE\"")
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pac-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PAC5},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"pac-corners\"}"),
            tool_call(
                4,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pac-corners-typed\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcpac\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{},\"persist\":true}}}}}}",
                    pac_fragment("\"APROBE\"")
                ),
            ),
            tool_call(5, "experiment.run", "{\"name\":\"pac-corners-typed\"}"),
            tool_call(6, "experiment.corners", &typed_args),
        ],
    );
    let direct = structured(&responses[0]).clone();
    let saved_run = structured(&responses[2]);
    assert_eq!(
        saved_run, &direct,
        "saved PAC run differs from the direct PAC call"
    );
    // The persisted run both calls produced is a `pac` manifest run.
    let run_id = saved_run
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pac");
    // A saved typed-instance source resolves exactly like the direct
    // typed call (same resolved analysis, same structured result).
    assert_eq!(
        structured(&responses[4]),
        structured(&responses[5]),
        "saved typed-source PAC run differs from the direct typed call"
    );

    // Mixed specs (PAC + each prior mode) are refused by name -- at
    // save when the store validator knows the arguments (-32602),
    // otherwise at run (store open / synthesis, -32001). Accept
    // either refusal point, as for Noise.
    for (name, extra) in [
        (
            "pac-both-driven",
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6".to_string(),
        ),
        (
            "pac-both-auto",
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11".to_string(),
        ),
        (
            "pac-both-hb",
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":3".to_string(),
        ),
        (
            "pac-both-dc",
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5".to_string(),
        ),
        (
            "pac-both-tran",
            ",\"tranStop\":2e-4,\"tranStep\":1e-6".to_string(),
        ),
        ("pac-both-ac", ",\"acFreq\":300".to_string()),
        ("pac-both-noise", ",\"noiseFreq\":300".to_string()),
    ] {
        let both_spec = format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpac\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{PAC5}{extra}}}}}"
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
                error_message(save_response).contains("pacPeriod")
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
                error_message(&responses[0]).contains("pacPeriod")
                    || error_message(&responses[0]).contains("mutually exclusive"),
                "{}",
                error_message(&responses[0])
            );
        }
    }

    // Hand-written spec files are refused at run time naming the
    // problem (validator at store open, or synthesis), before any
    // simulation: PAC + noise, PAC + driven, an out-of-range
    // pacPoints, a stop<start progression, and pacInputSource alone.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    let handwritten: [(&str, String, &str); 5] = [
        (
            "pac-both-noise-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpac\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PAC5},\"noiseFreq\":300}}}}"
            ),
            "pacPeriod",
        ),
        (
            "pac-both-driven-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpac\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PAC5},\
                 \"pssPeriod\":1e-3,\"pssTimeStep\":2e-6}}}}"
            ),
            "pacPeriod",
        ),
        (
            "pac-points-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpac\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{}}}}}",
                pac_fragment("\"APROBE\"").replace("\"pacPoints\":2", "\"pacPoints\":65")
            ),
            "pacPoints",
        ),
        (
            "pac-progression-handwritten",
            "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcpac\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"pacPeriod\":1e-3,\"pacHarmonics\":3,\
             \"pacStartFrequency\":1700,\"pacStopFrequency\":300,\"pacPoints\":2}}"
                .to_string(),
            "pacStopFrequency",
        ),
        (
            "pac-source-alone-handwritten",
            "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcpac\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"pacInputSource\":\"APROBE\"}}"
                .to_string(),
            "pacInputSource",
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
fn experiment_tools_list_the_pac_properties_additively() {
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
            ("pacPeriod", "number"),
            ("pacHarmonics", "integer"),
            ("pacInputSource", "string"),
            ("pacStartFrequency", "number"),
            ("pacStopFrequency", "number"),
            ("pacPoints", "integer"),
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
        // The prior-mode properties are still listed beside the new
        // arguments.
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
        for field in [
            "pacPeriod",
            "pacHarmonics",
            "pacInputSource",
            "pacStartFrequency",
            "pacStopFrequency",
            "pacPoints",
        ] {
            assert!(!required.contains(&field), "{name}: {required:?}");
        }
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        assert!(description.contains("pacPeriod"), "{name}: {description}");
        assert!(
            description.contains("mutually exclusive"),
            "{name}: {description}"
        );
        assert!(description.contains("k = 0"), "{name}: {description}");
        assert!(
            description.contains("first input frequency"),
            "{name}: {description}"
        );
        assert!(
            description.contains("pacStartFrequency"),
            "{name}: {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
