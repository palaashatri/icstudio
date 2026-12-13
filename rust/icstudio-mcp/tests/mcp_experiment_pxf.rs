//! MCP `experiment.*` PXF measure mode: the optional
//! `pxfPeriod`/`pxfHarmonics`/`pxfInputSources`/`pxfStartFrequency`/`pxfStopFrequency`/`pxfPoints`
//! group (all six required together; mutually exclusive with either
//! PSS pair, with the HB pair, with the DC quad, with the Tran pair,
//! with `acFreq`, with `noiseFreq`, and with the PAC group) switches
//! every measure/persist evaluation to a periodic-transfer-functions
//! (PXF) analysis and measures the first probe's `k = 0` sideband
//! magnitude at the measure node at the first input frequency
//! (`pxfStartFrequency`), on the analytic sine-RC fixture. Covers
//! the analytic corners magnitude (including the persisted `pxf`
//! manifest and the history descriptor, plus the absent-argument
//! legacy descriptor), Monte Carlo/yield spot shifts versus the
//! operating point, an optimize run converging to a finite
//! objective, the sensitivity gradient sign/magnitude, the
//! invalid/mutual-exclusion/grouping `-32602`-before-`-32003`
//! validation matrix (including the validator-mirrored duplicate /
//! count / DC-crossing pure-value refusals), `pxfInputSources`
//! resolution (typed instance, bound name, unknown named), saved-PXF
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
        "icstudio-mcp-experiment-pxf-{label}-{}-{}",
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

/// The analytic `k = 0` output magnitude of the voltage-probe-driven
/// RC network at `frequency` (Hz) with series resistance `r` (ohms)
/// into 1 uF: the unit probe phasor sets the `in` node small-signal
/// voltage to 1, so `|V(out)| = 1 / sqrt(1 + (omega*r*C)^2)` (the
/// `mcp_simulate_pac` / `mcp_simulate_pxf` derivation). The measure
/// is this value for the FIRST probe at the first input frequency
/// (`pxfStartFrequency` = 300 Hz below); under a unit current probe
/// the output is the parallel impedance magnitude, this value
/// times `r`.
fn analytic_out_magnitude(frequency: f64, resistance: f64) -> f64 {
    let omega_tau = 2.0 * std::f64::consts::PI * frequency * resistance * 1e-6;
    1.0 / (1.0 + omega_tau * omega_tau).sqrt()
}

const PXF_START: f64 = 300.0;
const PXF_STOP: f64 = 1700.0;

/// Relative band for the analytic magnitude assertions (the linear
/// circuit's `k = 0` block is exact up to the `GMIN` shunt and the
/// six-significant-digit rendering; 1e-4 keeps orders of magnitude
/// of margin while staying far tighter than any confusion with the
/// operating-point measure, which is 0 here).
const PXF_REL_BAND: f64 = 1e-4;

fn rel_close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() <= PXF_REL_BAND * expected.abs()
}

/// The six required PXF arguments (typed probe names), as a JSON
/// fragment body (no leading comma).
const PXF6: &str = "\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\
    \"pxfInputSources\":[\"APROBE\",\"IPROBE\"],\
    \"pxfStartFrequency\":300,\"pxfStopFrequency\":1700,\"pxfPoints\":2";

/// The PXF argument fragment with a JSON-array source list text.
fn pxf_fragment(sources_json: &str) -> String {
    format!(
        "\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\"pxfInputSources\":{sources_json},\
         \"pxfStartFrequency\":300,\"pxfStopFrequency\":1700,\"pxfPoints\":2"
    )
}

/// The five required PAC arguments (no input source), as a JSON
/// fragment body (no leading comma); used only for the PXF/PAC
/// mutual-exclusion cases.
const PAC5: &str = "\"pacPeriod\":1e-3,\"pacHarmonics\":3,\
    \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2";

/// Sine-RC schematic with a voltage probe and a current probe (the
/// `mcp_simulate_pxf` fixture): `APROBE` (bound as `V_APROBE`) in
/// series between the LO node and the RC input, `ZLO` the 1 kHz
/// sine LO (period 1e-3, matching `pxfPeriod`), `IPROBE` (bound as
/// `I_IPROBE`) a zero current source from the output node to ground,
/// `R1` taking the declared parameter `rval` (default `1k`), and
/// `C1` 1 uF to ground.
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

fn rcpxf_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "experiment-pxf-demo",
        icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rcpxf()).unwrap();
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
fn corners_pxf_first_probe_k0_matches_rc_at_start_and_persists_pxf_manifest() {
    let root = rcpxf_project("corners");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // PXF corners first (its history entry is entries[0] below).
            tool_call(
                1,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                     \"measure\":\"out\",{PXF6},\"persist\":true}}"
                ),
            ),
            // The same sweep at the operating point measures 0: the
            // probe and LO sources both carry no DC component.
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"rcpxf\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                 \"measure\":\"out\"}",
            ),
            // First-probe semantics: with the current probe first,
            // the measure is that probe's k=0 column, the parallel
            // impedance magnitude R / sqrt(1 + (omega*R*C)^2).
            tool_call(
                3,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{}}}",
                    pxf_fragment("[\"IPROBE\",\"APROBE\"]")
                ),
            ),
            // Measuring the probe-driven node itself reads the unit
            // (voltage) probe phasor magnitude, 1, at the first
            // frequency.
            tool_call(
                4,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"in\",{}}}",
                    pxf_fragment("[\"APROBE\"]")
                ),
            ),
            tool_call(
                5,
                "experiment.history",
                "{\"schematic\":\"rcpxf\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let body = structured(&responses[0]);
    let values = corner_values(body);
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = analytic_out_magnitude(PXF_START, r);
        assert!(
            rel_close(*value, exact),
            "r={r} first-probe k0 magnitude {value} vs analytic {exact} at {PXF_START} Hz"
        );
    }
    // Persisted runs are PXF runs: the manifest analysis is `pxf`
    // and the persisted `{probe}|out|sb+0|mag|` signals carry the
    // full input-frequency axis, whose first sample is the measure
    // for the first probe.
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
        assert_eq!(stored.manifest().analysis, "pxf");
        let carrier = stored
            .signals()
            .get("V_APROBE|out|sb+0|mag|")
            .unwrap_or_else(|| {
                panic!(
                    "persisted first-probe k0 signal: {:?}",
                    stored.signals().keys().collect::<Vec<_>>()
                )
            });
        assert_eq!(carrier.unit, "V", "persisted k0 unit: {carrier:?}");
        assert_eq!(carrier.axis, vec![PXF_START, PXF_STOP]);
        assert_eq!(carrier.values.len(), 2);
        for (value, frequency) in carrier.values.iter().zip([PXF_START, PXF_STOP]) {
            let exact = analytic_out_magnitude(frequency, r);
            assert!(
                rel_close(*value, exact),
                "persisted k0 {value} vs analytic {exact} at {frequency} Hz (r={r})"
            );
        }
        // The second probe's carrier is the current-probe transfer,
        // R times the voltage-probe transfer (never the measure
        // while the voltage probe is first).
        let second = stored
            .signals()
            .get("I_IPROBE|out|sb+0|mag|")
            .expect("persisted second-probe k0 signal");
        assert_eq!(second.unit, "V/A");
        for (value, frequency) in second.values.iter().zip([PXF_START, PXF_STOP]) {
            let exact = r * analytic_out_magnitude(frequency, r);
            assert!(
                rel_close(*value, exact),
                "persisted second-probe k0 {value} vs analytic {exact} at {frequency} Hz (r={r})"
            );
        }
        // LTI circuit: every k != 0 sideband vanishes.
        let sideband = stored
            .signals()
            .get("V_APROBE|out|sb+1|mag|")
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
    // Reversed probe order: the first (current) probe's column is
    // measured, R times the voltage-probe transfer at the start.
    let reversed_values = corner_values(structured(&responses[2]));
    let reversed_exact = 1000.0 * analytic_out_magnitude(PXF_START, 1000.0);
    assert!(
        rel_close(reversed_values[0], reversed_exact),
        "reversed first-probe k0 magnitude {} vs analytic {reversed_exact}",
        reversed_values[0]
    );
    // The probe-driven node itself measures the unit phasor.
    let driven_values = corner_values(structured(&responses[3]));
    assert!(
        rel_close(driven_values[0], 1.0),
        "driven-node k0 magnitude {} vs analytic 1",
        driven_values[0]
    );
    // History descriptors: the PXF group appends LAST, in
    // pxfPeriod/pxfHarmonics/pxfInputSources/pxfStartFrequency/
    // pxfStopFrequency/pxfPoints order (the source array spelled
    // with no spaces, typed names verbatim), and the
    // absent-argument call hashes the legacy descriptor
    // byte-identically.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rcpxf",
        "rval",
        &["1k".to_string(), "2k".to_string()],
        "out",
    );
    let num = icstudio_project::experiment_history_number;
    let pxf_fragment_for = |base: &str, sources_json: &str| {
        let mut expected = base.trim_end_matches('}').to_string();
        expected.push_str(&format!(
            ",\"pxfPeriod\":{},\"pxfHarmonics\":3,\"pxfInputSources\":{sources_json},\
             \"pxfStartFrequency\":{},\"pxfStopFrequency\":{},\"pxfPoints\":2}}",
            num(1e-3),
            num(PXF_START),
            num(PXF_STOP)
        ));
        expected
    };
    let expected = pxf_fragment_for(&legacy, "[\"APROBE\",\"IPROBE\"]");
    let expected_hash = icstudio_project::experiment_history_input_hash(&expected);
    let legacy_one = icstudio_project::experiment_history_corners_descriptor(
        "rcpxf",
        "rval",
        &["1k".to_string()],
        "out",
    );
    let expected_reversed = pxf_fragment_for(&legacy_one, "[\"IPROBE\",\"APROBE\"]");
    let expected_reversed_hash =
        icstudio_project::experiment_history_input_hash(&expected_reversed);
    let legacy_in = icstudio_project::experiment_history_corners_descriptor(
        "rcpxf",
        "rval",
        &["1k".to_string()],
        "in",
    );
    let expected_driven = pxf_fragment_for(&legacy_in, "[\"APROBE\"]");
    let expected_driven_hash = icstudio_project::experiment_history_input_hash(&expected_driven);
    let entries = structured(&responses[4])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 4);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(expected_hash.as_str()),
        "pxf-extended descriptor: {expected}"
    );
    assert_eq!(
        entries[1].get("inputHash").and_then(JsonValue::as_str),
        Some(icstudio_project::experiment_history_input_hash(&legacy).as_str()),
        "absent PXF group must keep the legacy descriptor: {legacy}"
    );
    assert_eq!(
        entries[2].get("inputHash").and_then(JsonValue::as_str),
        Some(expected_reversed_hash.as_str()),
        "reversed-probe descriptor: {expected_reversed}"
    );
    assert_eq!(
        entries[3].get("inputHash").and_then(JsonValue::as_str),
        Some(expected_driven_hash.as_str()),
        "single-probe descriptor: {expected_driven}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pxf_input_source_resolution_typed_bound_and_unknown() {
    let root = rcpxf_project("source");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let corners = |sources_json: &str| {
        format!(
            "{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",{},\"persist\":true}}",
            pxf_fragment(sources_json)
        )
    };
    let responses = serve(
        &server,
        &[
            // Typed schematic instance names.
            tool_call(1, "experiment.corners", &corners("[\"APROBE\",\"IPROBE\"]")),
            // Already-bound element names.
            tool_call(
                2,
                "experiment.corners",
                &corners("[\"V_APROBE\",\"I_IPROBE\"]"),
            ),
            // Mixed typed + bound spellings.
            tool_call(
                3,
                "experiment.corners",
                &corners("[\"APROBE\",\"I_IPROBE\"]"),
            ),
            // Unknown names pass through verbatim to the core's
            // named unknown-source refusal, in either position.
            tool_call(4, "experiment.corners", &corners("[\"NOPE\",\"IPROBE\"]")),
            tool_call(5, "experiment.corners", &corners("[\"APROBE\",\"NOPE\"]")),
        ],
    );
    let exact = analytic_out_magnitude(PXF_START, 1000.0);
    let mut run_ids = Vec::new();
    for response in &responses[..3] {
        let body = structured(response);
        let values = corner_values(body);
        assert!(
            rel_close(values[0], exact),
            "first-probe k0 magnitude {} vs analytic {exact} ({body:?})",
            values[0]
        );
        let persisted = body
            .get("persistedRuns")
            .and_then(JsonValue::as_array)
            .expect("persistedRuns array");
        run_ids.push(persisted[0].as_str().expect("persisted run id").to_string());
    }
    // Typed instance names, bound names, and mixed spellings all
    // resolve to the same bound probe sources, so they are the
    // same run.
    for run_id in &run_ids[1..] {
        assert_eq!(
            run_id, &run_ids[0],
            "resolved PXF runs must share one run id: {run_ids:?}"
        );
    }
    // An unknown source (in either list position) surfaces verbatim
    // in the corner error slot.
    for response in &responses[3..] {
        let body = structured(response);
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
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_and_yield_pxf_spot_shift_vs_operating_point() {
    let root = rcpxf_project("mc-yield");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let exact = analytic_out_magnitude(PXF_START, 1000.0);
    let mc_args = |pxf: bool| {
        let suffix = if pxf {
            format!(",{PXF6}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rcpxf\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}]{suffix}}}"
        )
    };
    let yield_args = |pxf: bool| {
        let suffix = if pxf {
            format!(",{PXF6}")
        } else {
            String::new()
        };
        format!(
            "{{\"schematic\":\"rcpxf\",\"measure\":\"out\",\"seed\":7,\"samples\":4,\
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
    // Every PXF sample lands within a few percent of the analytic
    // magnitude at rval ~= 1000 (stddev 10 ohms moves it by <1%);
    // the operating-point samples measure 0, so the shift is clear.
    let pxf_samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(pxf_samples.len(), 3);
    for sample in pxf_samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - exact).abs() <= 0.05 * exact,
            "pxf sample {value} vs analytic {exact}"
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
    // The spec window brackets the PXF magnitude but not the
    // operating point, so PXF yield is 1 and the legacy yield is 0.
    let pxf_yield = structured(&responses[2]);
    assert_eq!(
        pxf_yield.get("passing").and_then(JsonValue::as_i64),
        Some(4)
    );
    assert_eq!(
        pxf_yield.get("yield").and_then(JsonValue::as_f64),
        Some(1.0),
        "{pxf_yield:?}"
    );
    assert_eq!(
        pxf_yield.get("failedMeasures").and_then(JsonValue::as_i64),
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
fn optimize_and_sensitivity_pxf() {
    let root = rcpxf_project("opt-sens");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // The magnitude at rval=2000 is the optimize target; the start is
    // rval=1000. The magnitude decreases monotonically in rval at
    // the start frequency, so the search moves toward 2000.
    let target = analytic_out_magnitude(PXF_START, 2000.0);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"rcpxf\",\"measure\":\"out\",\"target\":{target},\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     {PXF6},\"maxIterations\":250,\"tolerance\":1e-6}}"
                ),
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"rcpxf\",\"measure\":\"out\",\"parameters\":[\"rval\"],{PXF6}}}"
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
    let start_residual = analytic_out_magnitude(PXF_START, 1000.0) - target;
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
    let exact = analytic_out_magnitude(PXF_START, 1000.0);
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
    let exact_gradient = (analytic_out_magnitude(PXF_START, 1000.0 + h_fd)
        - analytic_out_magnitude(PXF_START, 1000.0 - h_fd))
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
fn pxf_validation_is_32602_before_the_active_project_check_on_all_kinds() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    // Otherwise-valid argument objects per kind (the suffix is
    // appended before the closing brace).
    let bases: [(&str, &str); 5] = [
        (
            "experiment.corners",
            "{\"schematic\":\"rcpxf\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"",
        ),
        (
            "experiment.montecarlo",
            "{\"schematic\":\"rcpxf\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}]",
        ),
        (
            "experiment.yield",
            "{\"schematic\":\"rcpxf\",\"measure\":\"out\",\"seed\":7,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"normal\":{\"mean\":1000,\"stddev\":10}}],\
             \"spec\":{\"low\":0.2,\"high\":0.6}",
        ),
        (
            "experiment.optimize",
            "{\"schematic\":\"rcpxf\",\"measure\":\"out\",\"target\":0.25,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}]",
        ),
        (
            "experiment.sensitivity",
            "{\"schematic\":\"rcpxf\",\"measure\":\"out\",\"parameters\":[\"rval\"]",
        ),
    ];
    let pxf_with =
        |period: &str, harmonics: &str, sources: &str, start: &str, stop: &str, points: &str| {
            format!(
                ",\"pxfPeriod\":{period},\"pxfHarmonics\":{harmonics},\
             \"pxfInputSources\":{sources},\"pxfStartFrequency\":{start},\
             \"pxfStopFrequency\":{stop},\"pxfPoints\":{points}"
            )
        };
    let full = pxf_with("1e-3", "3", "[\"APROBE\",\"IPROBE\"]", "300", "1700", "2");
    let nine_distinct = "[\"S1\",\"S2\",\"S3\",\"S4\",\"S5\",\"S6\",\"S7\",\"S8\",\"S9\"]";
    let nine_same = "[\"APROBE\",\"APROBE\",\"APROBE\",\"APROBE\",\"APROBE\",\
                     \"APROBE\",\"APROBE\",\"APROBE\",\"APROBE\"]";
    let nine_blank_last = "[\"S1\",\"S2\",\"S3\",\"S4\",\"S5\",\"S6\",\"S7\",\"S8\",\"\"]";
    // (suffix, expected -32602 message fragments, forbidden fragments):
    // the mutual exclusions vs every prior mode (driven wording
    // first, mutual before grouping and values), the six-key
    // grouping (first present requires first missing), every value
    // refusal (wrong-typed including null, non-finite, non-positive,
    // non-integer, out of range, the source-list shape/count/
    // duplicate rules, the stop<start progression, and the mirrored
    // DC-crossing rejection at its validator position after the
    // progression), and the precedence pins (an invalid driven /
    // noise / PAC value beats the PXF mutual, the PXF mutual beats
    // an invalid PXF value, the grouping beats the PXF values, the
    // period beats the sources, the sources beat the start
    // frequency, the count beats duplicates, blank beats count,
    // points and progression beat DC-crossing).
    let mut cases: Vec<(String, Vec<&str>, Vec<&str>)> = vec![
        (
            format!(",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6{full}"),
            vec!["'pssPeriod'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11{full}"),
            vec!["'pssAutoPeriod'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"hbPeriod\":1e-3,\"hbHarmonics\":3{full}"),
            vec!["'hbPeriod'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5{full}"),
            vec!["'dcSource'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"tranStop\":2e-4,\"tranStep\":1e-6{full}"),
            vec!["'tranStop'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"acFreq\":300{full}"),
            vec!["'acFreq'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",\"noiseFreq\":300{full}"),
            vec!["'noiseFreq'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",{PAC5}{full}"),
            vec!["'pacPeriod'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            // A single PXF key still counts as PXF presence for the
            // mutual exclusions (before the grouping).
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6,\"pxfPeriod\":1e-3".to_string(),
            vec!["'pssPeriod'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            format!(",{PAC5},\"pxfPoints\":2"),
            vec!["'pacPeriod'/'pxfPeriod'", "mutually exclusive"],
            vec![],
        ),
        (
            // Grouping: first present requires first missing (each
            // of the six keys missing in turn).
            ",\"pxfHarmonics\":3,\"pxfInputSources\":[\"APROBE\"],\
             \"pxfStartFrequency\":300,\"pxfStopFrequency\":1700,\"pxfPoints\":2"
                .to_string(),
            vec!["'pxfHarmonics' requires 'pxfPeriod'"],
            vec![],
        ),
        (
            ",\"pxfPeriod\":1e-3,\"pxfInputSources\":[\"APROBE\"],\
             \"pxfStartFrequency\":300,\"pxfStopFrequency\":1700,\"pxfPoints\":2"
                .to_string(),
            vec!["'pxfPeriod' requires 'pxfHarmonics'"],
            vec![],
        ),
        (
            ",\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\
             \"pxfStartFrequency\":300,\"pxfStopFrequency\":1700,\"pxfPoints\":2"
                .to_string(),
            vec!["'pxfPeriod' requires 'pxfInputSources'"],
            vec![],
        ),
        (
            ",\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\"pxfInputSources\":[\"APROBE\"],\
             \"pxfStopFrequency\":1700,\"pxfPoints\":2"
                .to_string(),
            vec!["'pxfPeriod' requires 'pxfStartFrequency'"],
            vec![],
        ),
        (
            ",\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\"pxfInputSources\":[\"APROBE\"],\
             \"pxfStartFrequency\":300,\"pxfPoints\":2"
                .to_string(),
            vec!["'pxfPeriod' requires 'pxfStopFrequency'"],
            vec![],
        ),
        (
            ",\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\"pxfInputSources\":[\"APROBE\"],\
             \"pxfStartFrequency\":300,\"pxfStopFrequency\":1700"
                .to_string(),
            vec!["'pxfPeriod' requires 'pxfPoints'"],
            vec![],
        ),
        (
            // The grouping wins over the PXF values.
            ",\"pxfPeriod\":0".to_string(),
            vec!["'pxfPeriod' requires 'pxfHarmonics'"],
            vec!["invalid 'pxfPeriod'"],
        ),
        (
            // A driven-invalid value beats the PXF mutual exclusion
            // (validator order: driven pair first).
            format!(",\"pssPeriod\":0,\"pssTimeStep\":2e-6{full}"),
            vec!["'pssPeriod'"],
            vec!["mutually exclusive"],
        ),
        (
            // An invalid noiseFreq value beats the PXF mutual
            // exclusion (the Noise stage runs before the PXF stage).
            format!(",\"noiseFreq\":0{full}"),
            vec!["'noiseFreq'", "positive"],
            vec!["pxfPeriod"],
        ),
        (
            // An invalid PAC value beats the PXF/PAC mutual
            // exclusion (the PAC stage runs before the PXF stage).
            format!(
                ",\"pacPeriod\":0,\"pacHarmonics\":3,\
                 \"pacStartFrequency\":300,\"pacStopFrequency\":1700,\"pacPoints\":2{full}"
            ),
            vec!["'pacPeriod'", "positive"],
            vec!["mutually exclusive", "pxfPeriod"],
        ),
        (
            // A valid PAC group with an invalid PXF value: the PXF
            // mutual exclusion wins over the PXF values.
            format!(
                ",{PAC5}{}",
                pxf_with("0", "3", "[\"APROBE\"]", "300", "1700", "2")
            ),
            vec!["'pacPeriod'/'pxfPeriod'", "mutually exclusive"],
            vec!["invalid 'pxfPeriod'"],
        ),
    ];
    // Value refusals on an otherwise well-formed PXF group.
    let value_cases: Vec<(String, Vec<&str>, Vec<&str>)> = vec![
        (
            pxf_with("\"1ms\"", "3", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfPeriod'"],
            vec![],
        ),
        (
            pxf_with("null", "3", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfPeriod'"],
            vec![],
        ),
        (
            pxf_with("1e999", "3", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfPeriod'"],
            vec![],
        ),
        (
            pxf_with("0", "3", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfPeriod'", "positive"],
            vec![],
        ),
        (
            pxf_with("-1e-3", "3", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfPeriod'", "positive"],
            vec![],
        ),
        (
            pxf_with("1e-3", "0", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfHarmonics'", "between 1 and 10"],
            vec![],
        ),
        (
            pxf_with("1e-3", "11", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfHarmonics'", "between 1 and 10"],
            vec![],
        ),
        (
            pxf_with("1e-3", "1.5", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfHarmonics'", "must be an integer between 1 and 10"],
            vec![],
        ),
        (
            pxf_with("1e-3", "\"3\"", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfHarmonics'", "must be an integer between 1 and 10"],
            vec![],
        ),
        (
            pxf_with("1e-3", "null", "[\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfHarmonics'", "must be an integer between 1 and 10"],
            vec![],
        ),
        // pxfInputSources shape: non-array, wrong-typed elements,
        // blank elements, and the empty array.
        (
            pxf_with("1e-3", "3", "\"APROBE\"", "300", "1700", "2"),
            vec!["'pxfInputSources'", "not an array"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "null", "300", "1700", "2"),
            vec!["'pxfInputSources'", "not an array"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "42", "300", "1700", "2"),
            vec!["'pxfInputSources'", "not an array"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[42]", "300", "1700", "2"),
            vec!["pxfInputSources[0]", "not a string"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[null]", "300", "1700", "2"),
            vec!["pxfInputSources[0]"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[true]", "300", "1700", "2"),
            vec!["pxfInputSources[0]"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"\"]", "300", "1700", "2"),
            vec!["pxfInputSources[0]", "blank"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"   \"]", "300", "1700", "2"),
            vec!["pxfInputSources[0]", "blank"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"APROBE\",\"\"]", "300", "1700", "2"),
            vec!["pxfInputSources[1]", "blank"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[]", "300", "1700", "2"),
            vec!["'pxfInputSources'", "at least one"],
            vec![],
        ),
        // The validator-mirrored pure-value source rules:
        // duplicates (verbatim equality) and the 1..=8 count.
        (
            pxf_with("1e-3", "3", "[\"APROBE\",\"APROBE\"]", "300", "1700", "2"),
            vec!["'pxfInputSources' contains duplicate probe 'APROBE' at indices 0 and 1"],
            vec![],
        ),
        (
            pxf_with(
                "1e-3",
                "3",
                "[\"APROBE\",\"IPROBE\",\"APROBE\"]",
                "300",
                "1700",
                "2",
            ),
            vec!["'pxfInputSources' contains duplicate probe 'APROBE' at indices 0 and 2"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", nine_distinct, "300", "1700", "2"),
            vec!["'pxfInputSources' must contain between 1 and 8 entries, found '9'"],
            vec![],
        ),
        (
            // The count wins over duplicates (validator order).
            pxf_with("1e-3", "3", nine_same, "300", "1700", "2"),
            vec!["must contain between 1 and 8 entries"],
            vec!["duplicate"],
        ),
        (
            // A blank entry wins over the count (validator order:
            // element shape before count).
            pxf_with("1e-3", "3", nine_blank_last, "300", "1700", "2"),
            vec!["pxfInputSources[8]", "blank"],
            vec!["between 1 and 8"],
        ),
        (
            // The period value wins over the source list (validator
            // value order).
            pxf_with("0", "3", "\"APROBE\"", "300", "1700", "2"),
            vec!["invalid 'pxfPeriod'"],
            vec!["pxfInputSources"],
        ),
        (
            // The source list wins over the start frequency
            // (validator value order).
            pxf_with("1e-3", "3", "[\"APROBE\",\"APROBE\"]", "0", "1700", "2"),
            vec!["duplicate probe"],
            vec!["pxfStartFrequency"],
        ),
        (
            pxf_with("1e-3", "3", "[\"APROBE\"]", "0", "1700", "2"),
            vec!["'pxfStartFrequency'", "positive"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"APROBE\"]", "\"300\"", "1700", "2"),
            vec!["'pxfStartFrequency'"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"APROBE\"]", "300", "-1700", "2"),
            vec!["'pxfStopFrequency'", "positive"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"APROBE\"]", "300", "null", "2"),
            vec!["'pxfStopFrequency'"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"APROBE\"]", "300", "1700", "0"),
            vec!["'pxfPoints'", "between 1 and 64"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"APROBE\"]", "300", "1700", "65"),
            vec!["'pxfPoints'", "between 1 and 64"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"APROBE\"]", "300", "1700", "1.5"),
            vec!["'pxfPoints'", "must be an integer between 1 and 64"],
            vec![],
        ),
        (
            pxf_with("1e-3", "3", "[\"APROBE\"]", "300", "1700", "\"2\""),
            vec!["'pxfPoints'", "must be an integer between 1 and 64"],
            vec![],
        ),
        (
            // stop < start: the progression bound, validator wording.
            pxf_with("1e-3", "3", "[\"APROBE\"]", "1700", "300", "2"),
            vec![
                "'pxfStopFrequency' must be greater than or equal to \
                 'pxfStartFrequency'",
            ],
            vec![],
        ),
        (
            // DC crossing at f0 = 1000 Hz (period 1e-3): the first
            // swept frequency 1000 Hz lands on f_in + k*f0 = 0 at
            // k = -1, mirrored pure-value by the validator.
            pxf_with("1e-3", "3", "[\"APROBE\"]", "1000", "1700", "2"),
            vec![
                "'pxfStartFrequency'/'pxfStopFrequency' must not cross DC at a \
                 sideband",
                "crosses DC at sideband k = -1",
            ],
            vec![],
        ),
        (
            // A single-point sweep at the crossing frequency.
            pxf_with("1e-3", "1", "[\"APROBE\"]", "1000", "1000", "1"),
            vec!["must not cross DC", "crosses DC at sideband k = -1"],
            vec![],
        ),
        (
            // The progression bound wins over DC crossing (the
            // validator checks DC crossing after progression).
            pxf_with("1e-3", "3", "[\"APROBE\"]", "2000", "1000", "2"),
            vec!["'pxfStopFrequency' must be greater than or equal to"],
            vec!["cross DC"],
        ),
        (
            // The points bound wins over DC crossing (validator
            // value order).
            pxf_with("1e-3", "3", "[\"APROBE\"]", "1000", "1000", "65"),
            vec!["'pxfPoints'", "between 1 and 64"],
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
        // Well-formed PXF groups pass argument validation and reach
        // the active-project check.
        for suffix in [
            full.clone(),
            pxf_with(
                "1e-3",
                "3",
                "[\"V_APROBE\",\"I_IPROBE\"]",
                "300",
                "1700",
                "2",
            ),
            pxf_with("1e-3", "3", "[\"APROBE\"]", "300", "1700", "2"),
            pxf_with("1e-3", "3", "[\"IPROBE\",\"APROBE\"]", "300", "1700", "2"),
            // Verbatim-distinct names are not duplicates (no
            // trimming): well-formed here, existence is core-at-run
            // and is not probed before the active-project check.
            pxf_with("1e-3", "3", "[\"APROBE\",\"APROBE \"]", "300", "1700", "2"),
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
fn saved_pxf_run_equals_direct_and_mixed_refused() {
    let root = rcpxf_project("saved");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_args = format!(
        "{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{PXF6},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pxf-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcpxf\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PXF6},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"pxf-corners\"}"),
        ],
    );
    let direct = structured(&responses[0]).clone();
    let saved_run = structured(&responses[2]);
    assert_eq!(
        saved_run, &direct,
        "saved PXF run differs from the direct PXF call"
    );
    // The persisted run both calls produced is a `pxf` manifest run.
    let run_id = saved_run
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pxf");

    // Mixed specs (PXF + each prior mode) are refused by name -- at
    // save when the store validator knows the arguments (-32602),
    // otherwise at run (store open / synthesis, -32001). Accept
    // either refusal point, as for PAC.
    for (name, extra) in [
        (
            "pxf-both-driven",
            ",\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6".to_string(),
        ),
        (
            "pxf-both-auto",
            ",\"pssAutoPeriod\":8e-9,\"pssAutoTimeStep\":4e-11".to_string(),
        ),
        (
            "pxf-both-hb",
            ",\"hbPeriod\":1e-3,\"hbHarmonics\":3".to_string(),
        ),
        (
            "pxf-both-dc",
            ",\"dcSource\":\"V1\",\"dcStart\":0,\"dcStop\":2,\"dcStep\":0.5".to_string(),
        ),
        (
            "pxf-both-tran",
            ",\"tranStop\":2e-4,\"tranStep\":1e-6".to_string(),
        ),
        ("pxf-both-ac", ",\"acFreq\":300".to_string()),
        ("pxf-both-noise", ",\"noiseFreq\":300".to_string()),
        ("pxf-both-pac", format!(",{PAC5}")),
    ] {
        let both_spec = format!(
            "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",{PXF6}{extra}}}}}"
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
                error_message(save_response).contains("pxfPeriod")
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
                error_message(&responses[0]).contains("pxfPeriod")
                    || error_message(&responses[0]).contains("mutually exclusive"),
                "{}",
                error_message(&responses[0])
            );
        }
    }

    // Hand-written spec files are refused at run time naming the
    // problem (validator at store open, or synthesis), before any
    // simulation: PXF + PAC, PXF + noise, an out-of-range pxfPoints,
    // a stop<start progression, pxfPeriod alone, duplicate probes,
    // an over-cap probe list, and a DC-crossing frequency.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    let handwritten: [(&str, String, &str); 8] = [
        (
            "pxf-both-pac-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PXF6},{PAC5}}}}}"
            ),
            "pxfPeriod",
        ),
        (
            "pxf-both-noise-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{PXF6},\"noiseFreq\":300}}}}"
            ),
            "pxfPeriod",
        ),
        (
            "pxf-points-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{}}}}}",
                pxf_fragment("[\"APROBE\"]").replace("\"pxfPoints\":2", "\"pxfPoints\":65")
            ),
            "pxfPoints",
        ),
        (
            "pxf-progression-handwritten",
            "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcpxf\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\
             \"pxfInputSources\":[\"APROBE\"],\"pxfStartFrequency\":1700,\
             \"pxfStopFrequency\":300,\"pxfPoints\":2}}"
                .to_string(),
            "pxfStopFrequency",
        ),
        (
            "pxf-alone-handwritten",
            "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcpxf\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"pxfPeriod\":1e-3}}"
                .to_string(),
            "pxfPeriod",
        ),
        (
            "pxf-duplicate-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{}}}}}",
                pxf_fragment("[\"APROBE\",\"APROBE\"]")
            ),
            "duplicate probe",
        ),
        (
            "pxf-count-handwritten",
            format!(
                "{{\"kind\":\"corners\",\"spec\":{{\"schematic\":\"rcpxf\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",{}}}}}",
                pxf_fragment("[\"S1\",\"S2\",\"S3\",\"S4\",\"S5\",\"S6\",\"S7\",\"S8\",\"S9\"]")
            ),
            "pxfInputSources",
        ),
        (
            "pxf-dccrossing-handwritten",
            "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcpxf\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"pxfPeriod\":1e-3,\"pxfHarmonics\":3,\
             \"pxfInputSources\":[\"APROBE\"],\"pxfStartFrequency\":1000,\
             \"pxfStopFrequency\":1700,\"pxfPoints\":2}}"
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
fn experiment_tools_list_the_pxf_properties_additively() {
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
            ("pxfPeriod", "number"),
            ("pxfHarmonics", "integer"),
            ("pxfStartFrequency", "number"),
            ("pxfStopFrequency", "number"),
            ("pxfPoints", "integer"),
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
        // The probe list: an array of strings.
        let input_sources = properties
            .get("pxfInputSources")
            .unwrap_or_else(|| panic!("{name} pxfInputSources property"));
        assert_eq!(
            input_sources.get("type").and_then(JsonValue::as_str),
            Some("array"),
            "{name} pxfInputSources: {input_sources:?}"
        );
        assert_eq!(
            input_sources
                .get("items")
                .and_then(|items| items.get("type"))
                .and_then(JsonValue::as_str),
            Some("string"),
            "{name} pxfInputSources items: {input_sources:?}"
        );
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
            "pacPeriod",
            "pacHarmonics",
            "pacInputSource",
            "pacStartFrequency",
            "pacStopFrequency",
            "pacPoints",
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
            "pxfPeriod",
            "pxfHarmonics",
            "pxfInputSources",
            "pxfStartFrequency",
            "pxfStopFrequency",
            "pxfPoints",
        ] {
            assert!(!required.contains(&field), "{name}: {required:?}");
        }
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        assert!(description.contains("pxfPeriod"), "{name}: {description}");
        assert!(
            description.contains("pxfInputSources"),
            "{name}: {description}"
        );
        assert!(
            description.contains("mutually exclusive"),
            "{name}: {description}"
        );
        assert!(description.contains("k = 0"), "{name}: {description}");
        assert!(description.contains("first probe"), "{name}: {description}");
        assert!(
            description.contains("first input frequency"),
            "{name}: {description}"
        );
        assert!(
            description.contains("pxfStartFrequency"),
            "{name}: {description}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}
