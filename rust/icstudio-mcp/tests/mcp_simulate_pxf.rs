//! MCP `simulate` `pxf` analysis: bounded periodic transfer
//! functions (multi-probe periodic AC) about the HB trajectory of a
//! sine-RC circuit with a voltage probe and a current probe. The
//! circuit is linear, so each probe's `k = 0` sideband is analytic
//! (unit voltage probe: the RC transfer; unit current probe: the
//! RC parallel impedance) and every `k != 0` sideband vanishes;
//! bands are derived in-test (see [`analytic_out_magnitude`]). Also
//! covers the `parameters`-override branch (the netlist branch
//! consumes the same analysis value through the shared wrapper;
//! a deck-level HB run is not exercised because `SIN(...)` value
//! literals have no generic netlist binder path), the
//! `-32602`-before-`-32003` validation matrix (including stray
//! `period`/`harmonics` and the adaptive guard), named core runtime
//! refusals surfacing as `-32001` (duplicate probes, the 8-probe
//! cap, an unknown source, DC crossing), and the additive
//! `tools/list` schema.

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
        "icstudio-mcp-simulate-pxf-{label}-{}-{}",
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

/// Analytic `k = 0` output magnitude of the probe-driven RC network
/// under a unit voltage phasor at the `in` node: the probe sets the
/// `in` node small-signal voltage to 1 (the LO node is small-signal
/// ground through its ideal source), so
/// `|V(out)| = 1 / sqrt(1 + (omega*R*C)^2)` with `C = 1 uF`. Under a
/// unit current phasor drawn from the `out` node the output is the
/// parallel impedance magnitude `|Z| = R / sqrt(1 + (omega*R*C)^2)`
/// (volts per amp), i.e. this value times `R`. Band derivation: the
/// circuit is LTI, so each PXF `k = 0` block is exactly the AC
/// system with a unit probe (the spice S1 gate: the `GMIN = 1e-12` S
/// shunt in the PAC/PXF stamps perturbs an O(1) V coefficient at
/// ~1e-3 S branch admittances by ~1e-9), the HB trajectory of a
/// linear RC retains the fundamental exactly, and the summary
/// renders six significant digits (relative error <= 5e-7). The
/// asserted band (`1e-5` relative, floored at `1e-5` absolute)
/// covers both with an order of magnitude of margin.
fn analytic_out_magnitude(frequency: f64, resistance: f64) -> f64 {
    let omega_tau = 2.0 * std::f64::consts::PI * frequency * resistance * 1e-6;
    1.0 / (1.0 + omega_tau * omega_tau).sqrt()
}

fn assert_analytic(value: f64, exact: f64, label: &str) {
    let band = 1e-5 * exact.max(1.0);
    assert!(
        (value - exact).abs() <= band,
        "{label}: {value} vs analytic {exact} (band {band:e})"
    );
}

/// Sine-RC schematic with two distinct zero-valued probe sources:
/// `APROBE` (bound as `V_APROBE`), a voltage probe in series
/// between the LO node and the RC input, and `IPROBE` (bound as
/// `I_IPROBE`), a current probe from the output node to ground;
/// `ZLO` is the 1 kHz sine LO, `R1` takes the declared parameter
/// `rval` (default `1k`), and `C1` is 1 uF to ground.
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
        "simulate-pxf-demo",
        icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rcpxf()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn pxf_args(extra: &str) -> String {
    format!(
        "{{\"name\":\"rcpxf\",\"analysis\":\"pxf\",\"period\":1e-3,\"harmonics\":3,\
         \"inputSources\":[\"V_APROBE\",\"I_IPROBE\"],\
         \"startFrequency\":300,\"stopFrequency\":1700,\"points\":2{extra}}}"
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

fn pxf_block(body: &JsonValue) -> &JsonValue {
    body.get("pxf").expect("pxf counters block")
}

fn pxf_input_sources(body: &JsonValue) -> Vec<&str> {
    pxf_block(body)
        .get("inputSources")
        .and_then(JsonValue::as_array)
        .expect("pxf inputSources array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect()
}

#[test]
fn pxf_two_probe_matches_analytic_per_probe_and_persists_sidebands() {
    let root = rcpxf_project("e2e");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Explicit two-probe schematic run, persisted: full
            // probe/sideband contract.
            tool_call(1, "simulate", &pxf_args(",\"persist\":true")),
            // The parameters-override branch consumes the same pxf
            // analysis: rval = 2k moves both analytic transfers.
            tool_call(
                2,
                "simulate",
                &pxf_args(",\"parameters\":{\"rval\":\"2k\"}"),
            ),
            // Probe order is preserved (reversed list, different run).
            tool_call(
                3,
                "simulate",
                &pxf_args("").replace("\"V_APROBE\",\"I_IPROBE\"", "\"I_IPROBE\",\"V_APROBE\""),
            ),
        ],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("analysis").and_then(JsonValue::as_str),
        Some("pxf")
    );
    let pxf = pxf_block(body);
    assert_eq!(pxf.get("period").and_then(JsonValue::as_f64), Some(1e-3));
    assert_eq!(pxf.get("harmonics").and_then(JsonValue::as_i64), Some(3));
    // M = 3 * (2H + 1) samples per period at H = 3.
    assert_eq!(
        pxf.get("samplesPerPeriod").and_then(JsonValue::as_i64),
        Some(21)
    );
    assert_eq!(pxf.get("points").and_then(JsonValue::as_i64), Some(2));
    // Flattened bound probe names, in list order.
    assert_eq!(pxf_input_sources(body), ["V_APROBE", "I_IPROBE"]);
    for field in ["residualRatio", "hbResidualRatio"] {
        let ratio = pxf
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {pxf:?}"));
        assert!(ratio <= 1.0, "{field} {ratio:e} over the acceptance bound");
    }
    // The summary sweep is the FIRST probe's k = 0 preview: the
    // voltage probe sets the `in` phasor magnitude to 1 and `out`
    // follows the analytic RC transfer at 300 Hz and 1700 Hz.
    let out = signal_named(body, "out|mag|");
    assert_eq!(out.get("unit").and_then(JsonValue::as_str), Some("V"));
    assert_eq!(out.get("samples").and_then(JsonValue::as_i64), Some(2));
    for (field, frequency) in [("first", 300.0), ("last", 1700.0)] {
        let value = out
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {out:?}"));
        assert_analytic(
            value,
            analytic_out_magnitude(frequency, 1000.0),
            "summary out",
        );
    }
    let input = signal_named(body, "in|mag|");
    for field in ["first", "last"] {
        let value = input
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {input:?}"));
        assert_analytic(value, 1.0, "summary in");
    }
    let explicit_run = body
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("explicit run id")
        .to_string();

    // Persisted: `{probe}|{node}|sb{k:+}|mag|` for every probe
    // (2), every non-ground node (lo, in, out = 3), and every
    // sideband (7 at H = 3): 42 signals, analysis `pxf`.
    let run_id = body
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun")
        .to_string();
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pxf");
    assert_eq!(stored.signals().len(), 42);
    // Per-probe k = 0 carriers match their analytic transfers.
    let v_carrier = stored
        .signals()
        .get("V_APROBE|out|sb+0|mag|")
        .expect("persisted k=0 voltage-probe out signal");
    assert_eq!(v_carrier.unit, "V");
    assert_eq!(v_carrier.axis, vec![300.0, 1700.0]);
    for (value, frequency) in v_carrier.values.iter().zip([300.0, 1700.0]) {
        assert_analytic(
            *value,
            analytic_out_magnitude(frequency, 1000.0),
            "persisted V_APROBE k0 out",
        );
    }
    let i_carrier = stored
        .signals()
        .get("I_IPROBE|out|sb+0|mag|")
        .expect("persisted k=0 current-probe out signal");
    assert_eq!(i_carrier.unit, "V/A");
    assert_eq!(i_carrier.axis, vec![300.0, 1700.0]);
    for (value, frequency) in i_carrier.values.iter().zip([300.0, 1700.0]) {
        assert_analytic(
            *value,
            1000.0 * analytic_out_magnitude(frequency, 1000.0),
            "persisted I_IPROBE k0 out",
        );
    }
    // The voltage probe also sets the `in` carrier to the unit
    // phasor; the current probe leaves `in` at its analytic value
    // (the in-node voltage through R1 into the driven out node,
    // magnitude |Z| / R times the unit current... asserted as the
    // voltage divider complement only via vanishing k != 0 below).
    let v_in = stored
        .signals()
        .get("V_APROBE|in|sb+0|mag|")
        .expect("persisted k=0 voltage-probe in signal");
    assert_eq!(v_in.unit, "V");
    for value in &v_in.values {
        assert_analytic(*value, 1.0, "persisted V_APROBE k0 in");
    }
    // LTI circuit: every k != 0 sideband vanishes for both probes
    // (decoupled blocks, drive only in k = 0; machine-roundoff
    // magnitudes only).
    for name in [
        "V_APROBE|out|sb+1|mag|",
        "V_APROBE|out|sb-1|mag|",
        "V_APROBE|in|sb-3|mag|",
        "I_IPROBE|out|sb+1|mag|",
        "I_IPROBE|out|sb-3|mag|",
        "I_IPROBE|in|sb+2|mag|",
    ] {
        let sideband = stored
            .signals()
            .get(name)
            .unwrap_or_else(|| panic!("persisted signal '{name}'"));
        for value in &sideband.values {
            assert!(
                value.abs() <= 1e-9,
                "LTI sideband {name} = {value:e} must vanish"
            );
        }
    }

    // Parameters branch: rval = 2k gives the 2 k analytic transfer
    // in the first-probe preview.
    let overridden = structured(&responses[1]);
    assert_eq!(pxf_input_sources(overridden), ["V_APROBE", "I_IPROBE"]);
    let out = signal_named(overridden, "out|mag|");
    for (field, frequency) in [("first", 300.0), ("last", 1700.0)] {
        let value = out
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {out:?}"));
        assert_analytic(
            value,
            analytic_out_magnitude(frequency, 2000.0),
            "parameters k0 out",
        );
    }

    // Reversed probe order: the block reports the reversed list
    // and the run identity differs (ordered transfer columns).
    let reversed = structured(&responses[2]);
    assert_eq!(pxf_input_sources(reversed), ["I_IPROBE", "V_APROBE"]);
    assert_ne!(
        reversed
            .get("runId")
            .and_then(JsonValue::as_str)
            .expect("reversed run id"),
        explicit_run.as_str()
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pxf_typed_and_flattened_probe_names_spot_check() {
    // Inverted from the landed PXF slice's spot-check, which pinned
    // typed schematic names as a `-32001` unknown-source refusal on
    // the schematic branch (the then-known inconsistency vs the
    // CLI). The schematic branch now resolves each typed name
    // against the bound circuit before building, matching the CLI,
    // so typed, flattened, and mixed spellings all run and fold
    // one run id.
    let root = rcpxf_project("names");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Flattened bound element names.
            tool_call(1, "simulate", &pxf_args("")),
            // Typed schematic instance names.
            tool_call(
                2,
                "simulate",
                &pxf_args("").replace("\"V_APROBE\",\"I_IPROBE\"", "\"APROBE\",\"IPROBE\""),
            ),
            // Mixed typed + flattened, persisted for the per-probe
            // spot checks below.
            tool_call(
                3,
                "simulate",
                &pxf_args(",\"persist\":true")
                    .replace("\"V_APROBE\",\"I_IPROBE\"", "\"APROBE\",\"I_IPROBE\""),
            ),
        ],
    );
    let flattened = structured(&responses[0]);
    assert_eq!(pxf_input_sources(flattened), ["V_APROBE", "I_IPROBE"]);
    let flattened_run = flattened
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("flattened run id");
    for response in &responses[1..] {
        let body = structured(response);
        assert_eq!(
            pxf_input_sources(body),
            ["V_APROBE", "I_IPROBE"],
            "{body:?}"
        );
        assert_eq!(
            body.get("runId").and_then(JsonValue::as_str),
            Some(flattened_run),
            "typed/mixed spellings must fold the flattened run id: {body:?}"
        );
    }
    // Summary (first probe) k = 0 analytic spot values on the
    // all-typed run.
    let typed = structured(&responses[1]);
    let out = signal_named(typed, "out|mag|");
    for (field, frequency) in [("first", 300.0), ("last", 1700.0)] {
        let value = out
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {out:?}"));
        assert_analytic(
            value,
            analytic_out_magnitude(frequency, 1000.0),
            "typed summary out",
        );
    }
    let input = signal_named(typed, "in|mag|");
    for field in ["first", "last"] {
        let value = input
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {input:?}"));
        assert_analytic(value, 1.0, "typed summary in");
    }
    // Per-probe persisted k = 0 carriers on the mixed run: the
    // typed voltage probe and the flattened current probe.
    let mixed = structured(&responses[2]);
    let run_id = mixed
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun")
        .to_string();
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    let v_carrier = stored
        .signals()
        .get("V_APROBE|out|sb+0|mag|")
        .expect("persisted k=0 voltage-probe out signal");
    assert_eq!(v_carrier.unit, "V");
    for (value, frequency) in v_carrier.values.iter().zip([300.0, 1700.0]) {
        assert_analytic(
            *value,
            analytic_out_magnitude(frequency, 1000.0),
            "mixed V_APROBE k0 out",
        );
    }
    let i_carrier = stored
        .signals()
        .get("I_IPROBE|out|sb+0|mag|")
        .expect("persisted k=0 current-probe out signal");
    assert_eq!(i_carrier.unit, "V/A");
    for (value, frequency) in i_carrier.values.iter().zip([300.0, 1700.0]) {
        assert_analytic(
            *value,
            1000.0 * analytic_out_magnitude(frequency, 1000.0),
            "mixed I_IPROBE k0 out",
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pxf_validation_is_32602_before_the_active_project_check() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    let base = |suffix: &str| {
        format!(
            "{{\"name\":\"rcpxf\",\"analysis\":\"pxf\",\"period\":1e-3,\"harmonics\":3,\
             \"inputSources\":[\"V_APROBE\"],\"startFrequency\":300,\"stopFrequency\":1700,\
             \"points\":2{suffix}}}"
        )
    };
    let with = |old: &str, new: &str, suffix: &str| base(suffix).replace(old, new);
    let sources = |value: &str| with("\"inputSources\":[\"V_APROBE\"]", value, "");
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
        // inputSources: required, non-empty array of non-blank
        // strings (no default probe in pxf, unlike pac).
        (
            with(",\"inputSources\":[\"V_APROBE\"]", "", ""),
            vec!["'inputSources'", "missing JSON array field 'inputSources'"],
            vec![],
        ),
        (
            sources("\"inputSources\":[]"),
            vec!["'inputSources'", "at least one"],
            vec![],
        ),
        (
            sources("\"inputSources\":\"V_APROBE\""),
            vec!["'inputSources'", "not an array"],
            vec![],
        ),
        (
            sources("\"inputSources\":null"),
            vec!["'inputSources'"],
            vec![],
        ),
        (
            sources("\"inputSources\":42"),
            vec!["'inputSources'"],
            vec![],
        ),
        (
            sources("\"inputSources\":[42]"),
            vec!["'inputSources'", "inputSources[0]", "not a string"],
            vec![],
        ),
        (
            sources("\"inputSources\":[null]"),
            vec!["inputSources[0]"],
            vec![],
        ),
        (
            sources("\"inputSources\":[true]"),
            vec!["inputSources[0]"],
            vec![],
        ),
        (
            sources("\"inputSources\":[\"\"]"),
            vec!["inputSources[0]", "blank"],
            vec![],
        ),
        (
            sources("\"inputSources\":[\"   \"]"),
            vec!["inputSources[0]", "blank"],
            vec![],
        ),
        (
            sources("\"inputSources\":[\"V_APROBE\",\"\"]"),
            vec!["inputSources[1]", "blank"],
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
            base(",\"adaptive\":true"),
            vec!["adaptive is only supported for tran"],
            vec![],
        ),
        // Stray pxf-family arguments on other analyses.
        (
            "{\"name\":\"rcpxf\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
             \"stopTime\":1e-3,\"period\":1e-3}"
                .to_string(),
            vec!["'period' is only supported for pss, pss-auto, hb, pac, and pxf"],
            vec![],
        ),
        (
            "{\"name\":\"rcpxf\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
             \"stopTime\":1e-3,\"harmonics\":3}"
                .to_string(),
            vec!["'harmonics' is only supported for hb, pac, and pxf"],
            vec![],
        ),
        (
            "{\"name\":\"rcpxf\",\"analysis\":\"pss\",\"period\":1e-3,\
             \"timeStep\":1e-6,\"harmonics\":3}"
                .to_string(),
            vec!["'harmonics' is only supported for hb, pac, and pxf"],
            vec![],
        ),
        (
            "{\"name\":\"rcpxf\",\"analysis\":\"ac\",\"startFrequency\":300,\
             \"stopFrequency\":1700,\"points\":2,\"period\":1e-3}"
                .to_string(),
            vec!["'period' is only supported for pss, pss-auto, hb, pac, and pxf"],
            vec![],
        ),
        // Order pins: period before harmonics; inputSources before
        // startFrequency.
        (
            "{\"name\":\"rcpxf\",\"analysis\":\"pxf\",\"startFrequency\":300,\
             \"stopFrequency\":1700,\"points\":2}"
                .to_string(),
            vec!["missing JSON number field 'period'"],
            vec!["harmonics"],
        ),
        (
            "{\"name\":\"rcpxf\",\"analysis\":\"pxf\",\"period\":1e-3,\"harmonics\":3,\
             \"stopFrequency\":1700,\"points\":2}"
                .to_string(),
            vec!["'inputSources'"],
            vec!["startFrequency"],
        ),
    ];
    let mut requests: Vec<String> = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    for (index, (arguments, fragments, forbidden)) in cases.iter().enumerate() {
        requests.push(tool_call(index as u64 + 1, "simulate", arguments));
        expectations.push((-32602, fragments.clone(), forbidden.clone()));
    }
    // Well-formed pxf passes argument validation and reaches the
    // -32003 check. Duplicate and over-cap probe lists also pass
    // MCP shape validation (core runtime refusals, by design) and
    // reach the same check here.
    for arguments in [
        base(""),
        sources("\"inputSources\":[\"V_APROBE\",\"V_APROBE\"]"),
        sources(
            "\"inputSources\":[\"V_APROBE\",\"V_APROBE\",\"V_APROBE\",\"V_APROBE\",\
             \"V_APROBE\",\"V_APROBE\",\"V_APROBE\",\"V_APROBE\",\"V_APROBE\"]",
        ),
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
fn pxf_core_refusals_surface_as_named_runtime_errors() {
    let root = rcpxf_project("core-refusals");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let with_sources = |sources: &str, extra: &str| {
        format!(
            "{{\"name\":\"rcpxf\",\"analysis\":\"pxf\",\"period\":1e-3,\"harmonics\":3,\
             \"inputSources\":{sources},\"startFrequency\":300,\"stopFrequency\":1700,\
             \"points\":2{extra}}}"
        )
    };
    let nine = "[\"V_APROBE\",\"V_APROBE\",\"V_APROBE\",\"V_APROBE\",\"V_APROBE\",\
                \"V_APROBE\",\"V_APROBE\",\"V_APROBE\",\"V_APROBE\"]";
    let dc_crossing = "{\"name\":\"rcpxf\",\"analysis\":\"pxf\",\"period\":1e-3,\
                      \"harmonics\":3,\"inputSources\":[\"V_APROBE\"],\
                      \"startFrequency\":1000,\"stopFrequency\":1000,\"points\":1}"
        .to_string();
    let too_many_points =
        with_sources("[\"V_APROBE\"]", "").replace("\"points\":2", "\"points\":65");
    let cases: Vec<(String, Vec<&str>)> = vec![
        (
            with_sources("[\"V_APROBE\",\"V_APROBE\"]", ""),
            vec!["duplicate probe 'V_APROBE'"],
        ),
        (with_sources(nine, ""), vec!["probe count 9", "cap 8"]),
        (
            with_sources("[\"V_NOPE\"]", ""),
            vec!["unknown independent source 'V_NOPE'"],
        ),
        (
            with_sources("[\"V_APROBE\",\"NOPE\"]", ""),
            vec!["unknown independent source 'NOPE'"],
        ),
        (dc_crossing, vec!["crosses DC"]),
        (too_many_points, vec!["input point count 65", "cap 64"]),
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
fn simulate_tools_list_advertises_pxf_additively() {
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
    assert_eq!(
        analyses,
        [
            "op", "dc", "tran", "pss", "pss-auto", "hb", "pac", "pxf", "pnoise", "ac", "noise"
        ]
    );
    for (field, ty) in [
        ("period", "number"),
        ("harmonics", "integer"),
        ("inputSource", "string"),
        ("startFrequency", "number"),
        ("stopFrequency", "number"),
        ("points", "integer"),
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
    // The new inputSources property: an array of strings.
    let input_sources = properties
        .get("inputSources")
        .expect("simulate inputSources property");
    assert_eq!(
        input_sources.get("type").and_then(JsonValue::as_str),
        Some("array"),
        "simulate inputSources: {input_sources:?}"
    );
    assert_eq!(
        input_sources
            .get("items")
            .and_then(|items| items.get("type"))
            .and_then(JsonValue::as_str),
        Some("string"),
        "simulate inputSources items: {input_sources:?}"
    );
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["analysis"], "{required:?}");
    // Annotations are unchanged by the additive pxf schema.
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
    assert!(description.contains("pxf"), "{description}");
    assert!(description.contains("inputSources"), "{description}");
    assert!(description.contains("probes*points"), "{description}");
    let _ = std::fs::remove_dir_all(root);
}
