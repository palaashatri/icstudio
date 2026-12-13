//! MCP `simulate` `pac` analysis: bounded periodic AC about the HB
//! trajectory of a sine-RC circuit with a distinct probe source.
//! The circuit is linear, so the `k = 0` sideband is the analytic RC
//! transfer under a unit probe phasor and every `k != 0` sideband
//! vanishes; bands are derived in-test (see
//! [`analytic_out_magnitude`]). Also covers the landed core
//! `inputSource` defaulting contract (absent/empty selects the first
//! independent source), the `parameters`-override branch, the
//! `-32602`-before-`-32003` validation matrix (including stray
//! `period`/`harmonics` and the adaptive guard), and the additive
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
        "icstudio-mcp-simulate-pac-{label}-{}-{}",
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

/// Analytic `k = 0` output magnitude of the probe-driven RC network:
/// the unit probe phasor sets the `in` node small-signal voltage to
/// 1 (the LO node is small-signal ground through its ideal source),
/// so `|V(out)| = 1 / sqrt(1 + (omega*R*C)^2)` with `C = 1 uF`.
/// Band derivation for the summary assertions: the circuit is LTI,
/// so the PAC `k = 0` block is exactly the AC system with a unit
/// probe (the spice S1 gate: the `GMIN = 1e-12` S shunt in the PAC
/// stamps perturbs an O(1) V coefficient at ~1e-3 S branch
/// admittances by ~1e-9), the HB trajectory of a linear RC retains
/// the fundamental exactly, and the summary renders six significant
/// digits (abs error <= 5e-7 at these magnitudes). The asserted
/// 1e-5 band covers both with an order of magnitude of margin.
fn analytic_out_magnitude(frequency: f64, resistance: f64) -> f64 {
    let omega_tau = 2.0 * std::f64::consts::PI * frequency * resistance * 1e-6;
    1.0 / (1.0 + omega_tau * omega_tau).sqrt()
}

const ANALYTIC_BAND: f64 = 1e-5;

/// Sine-RC schematic with a distinct zero-volt probe source in
/// series between the LO node and the RC input: `APROBE` (bound as
/// `V_APROBE`) is added first so it is also the first independent
/// source the core default selects, `ZLO` is the 1 kHz sine LO,
/// `R1` takes the declared parameter `rval` (default `1k`), and
/// `C1` is 1 uF to ground.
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
        "simulate-pac-demo",
        icstudio_project::ObjectId::new(0x3333_4444_5555_6666, 0x7777_8888_9999_aaaa),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &rcpac()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

fn pac_args(extra: &str) -> String {
    format!(
        "{{\"name\":\"rcpac\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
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

#[test]
fn pac_k0_matches_analytic_rc_and_persists_sidebands() {
    let root = rcpac_project("e2e");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Explicit probe, persisted: full sideband contract.
            tool_call(
                1,
                "simulate",
                &pac_args(",\"inputSource\":\"V_APROBE\",\"persist\":true"),
            ),
            // The parameters-override branch consumes the same pac
            // analysis: rval = 2k moves the analytic transfer.
            tool_call(
                2,
                "simulate",
                &pac_args(",\"inputSource\":\"V_APROBE\",\"parameters\":{\"rval\":\"2k\"}"),
            ),
        ],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("analysis").and_then(JsonValue::as_str),
        Some("pac")
    );
    let pac = body.get("pac").expect("pac counters block");
    assert_eq!(pac.get("period").and_then(JsonValue::as_f64), Some(1e-3));
    assert_eq!(pac.get("harmonics").and_then(JsonValue::as_i64), Some(3));
    // M = 3 * (2H + 1) samples per period at H = 3.
    assert_eq!(
        pac.get("samplesPerPeriod").and_then(JsonValue::as_i64),
        Some(21)
    );
    assert_eq!(
        pac.get("inputSource").and_then(JsonValue::as_str),
        Some("V_APROBE")
    );
    for field in ["residualRatio", "hbResidualRatio"] {
        let ratio = pac
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {pac:?}"));
        assert!(ratio <= 1.0, "{field} {ratio:e} over the acceptance bound");
    }
    // The summary sweep is the k = 0 preview: the probe sets the
    // `in` node phasor magnitude to 1 and the `lo` node to 0, and
    // `out` follows the analytic RC transfer at 300 Hz and 1700 Hz.
    let out = signal_named(body, "out|mag|");
    assert_eq!(out.get("unit").and_then(JsonValue::as_str), Some("V"));
    assert_eq!(out.get("samples").and_then(JsonValue::as_i64), Some(2));
    for (field, frequency) in [("first", 300.0), ("last", 1700.0)] {
        let value = out
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {out:?}"));
        let exact = analytic_out_magnitude(frequency, 1000.0);
        assert!(
            (value - exact).abs() <= ANALYTIC_BAND,
            "k0 out {field} {value} vs analytic {exact} at {frequency} Hz"
        );
    }
    let input = signal_named(body, "in|mag|");
    for field in ["first", "last"] {
        let value = input
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {input:?}"));
        assert!(
            (value - 1.0).abs() <= ANALYTIC_BAND,
            "k0 in {field} {value} vs unit probe phasor 1"
        );
    }

    // Persisted: `<node>|sb{k:+}|mag|` for every non-ground node
    // and sideband (3 nodes x 7 sidebands at H = 3), analysis `pac`.
    let run_id = body
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun")
        .to_string();
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pac");
    assert_eq!(stored.signals().len(), 21);
    let carrier = stored
        .signals()
        .get("out|sb+0|mag|")
        .expect("persisted k=0 out signal");
    assert_eq!(carrier.unit, "V");
    assert_eq!(carrier.axis, vec![300.0, 1700.0]);
    for (value, frequency) in carrier.values.iter().zip([300.0, 1700.0]) {
        let exact = analytic_out_magnitude(frequency, 1000.0);
        assert!(
            (value - exact).abs() <= ANALYTIC_BAND,
            "persisted k0 {value} vs analytic {exact} at {frequency} Hz"
        );
    }
    // LTI circuit: every k != 0 sideband vanishes (decoupled blocks,
    // drive only in k = 0; machine-roundoff magnitudes only).
    for name in [
        "out|sb+1|mag|",
        "out|sb-1|mag|",
        "out|sb-3|mag|",
        "in|sb+3|mag|",
    ] {
        let sideband = stored
            .signals()
            .get(name)
            .unwrap_or_else(|| panic!("persisted signal '{name}'"));
        assert_eq!(sideband.unit, "V", "{name}");
        for value in &sideband.values {
            assert!(
                value.abs() <= 1e-9,
                "LTI sideband {name} = {value:e} must vanish"
            );
        }
    }

    // Parameters branch: rval = 2k gives the 2 k analytic transfer.
    let overridden = structured(&responses[1]);
    let out = signal_named(overridden, "out|mag|");
    for (field, frequency) in [("first", 300.0), ("last", 1700.0)] {
        let value = out
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {out:?}"));
        let exact = analytic_out_magnitude(frequency, 2000.0);
        assert!(
            (value - exact).abs() <= ANALYTIC_BAND,
            "parameters k0 out {field} {value} vs analytic {exact} at {frequency} Hz"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pac_input_source_defaults_per_the_core_resolve_contract() {
    let root = rcpac_project("default");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "simulate", &pac_args(",\"inputSource\":\"V_APROBE\"")),
            tool_call(2, "simulate", &pac_args("")),
            tool_call(3, "simulate", &pac_args(",\"inputSource\":\"\"")),
            tool_call(4, "simulate", &pac_args(",\"inputSource\":\"   \"")),
        ],
    );
    let explicit = structured(&responses[0]);
    assert_eq!(
        explicit
            .get("pac")
            .and_then(|pac| pac.get("inputSource"))
            .and_then(JsonValue::as_str),
        Some("V_APROBE")
    );
    let explicit_run = explicit
        .get("runId")
        .and_then(JsonValue::as_str)
        .expect("explicit run id")
        .to_string();
    // Absent, empty, and whitespace-only all select the first
    // independent source through the core resolve, so they are the
    // explicit-probe run itself (same resolved analysis, same id).
    for response in &responses[1..] {
        let body = structured(response);
        assert_eq!(
            body.get("pac")
                .and_then(|pac| pac.get("inputSource"))
                .and_then(JsonValue::as_str),
            Some("V_APROBE"),
            "{body:?}"
        );
        assert_eq!(
            body.get("runId").and_then(JsonValue::as_str),
            Some(explicit_run.as_str()),
            "defaulted run must reproduce the explicit run id: {body:?}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pac_typed_instance_name_resolves_to_the_flattened_run() {
    let root = rcpac_project("typed");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Flattened bound name.
            tool_call(1, "simulate", &pac_args(",\"inputSource\":\"V_APROBE\"")),
            // Typed schematic instance name: resolves on the
            // schematic branch to the same bound name and run.
            tool_call(2, "simulate", &pac_args(",\"inputSource\":\"APROBE\"")),
            // Truly unknown: passes through to the core, whose
            // named runtime refusal is today's surface, unchanged.
            tool_call(3, "simulate", &pac_args(",\"inputSource\":\"NOPE\"")),
        ],
    );
    let flattened = structured(&responses[0]);
    let typed = structured(&responses[1]);
    assert_eq!(
        typed
            .get("pac")
            .and_then(|pac| pac.get("inputSource"))
            .and_then(JsonValue::as_str),
        Some("V_APROBE"),
        "{typed:?}"
    );
    assert_eq!(
        typed.get("runId").and_then(JsonValue::as_str),
        flattened.get("runId").and_then(JsonValue::as_str),
        "typed and flattened spellings must fold the same run id"
    );
    // k = 0 analytic spot values at both sweep points.
    let out = signal_named(typed, "out|mag|");
    for (field, frequency) in [("first", 300.0), ("last", 1700.0)] {
        let value = out
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {out:?}"));
        let exact = analytic_out_magnitude(frequency, 1000.0);
        assert!(
            (value - exact).abs() <= ANALYTIC_BAND,
            "typed k0 out {field} {value} vs analytic {exact} at {frequency} Hz"
        );
    }
    let input = signal_named(typed, "in|mag|");
    for field in ["first", "last"] {
        let value = input
            .get(field)
            .and_then(JsonValue::as_f64)
            .unwrap_or_else(|| panic!("{field} in {input:?}"));
        assert!(
            (value - 1.0).abs() <= ANALYTIC_BAND,
            "typed k0 in {field} {value} vs unit probe phasor 1"
        );
    }
    assert_eq!(error_code(&responses[2]), -32001, "{:?}", responses[2]);
    assert_eq!(
        error_message(&responses[2]),
        "unknown independent source 'NOPE'"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pac_validation_is_32602_before_the_active_project_check() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    let base = |suffix: &str| {
        format!(
            "{{\"name\":\"rcpac\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
             \"startFrequency\":300,\"stopFrequency\":1700,\"points\":2{suffix}}}"
        )
    };
    let with = |old: &str, new: &str, suffix: &str| base(suffix).replace(old, new);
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
        (base(",\"inputSource\":42"), vec!["'inputSource'"], vec![]),
        (base(",\"inputSource\":null"), vec!["'inputSource'"], vec![]),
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
        // Stray pac/hb-family arguments on other analyses.
        (
            "{\"name\":\"rcpac\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
             \"stopTime\":1e-3,\"period\":1e-3}"
                .to_string(),
            vec!["'period' is only supported for pss, pss-auto, hb, pac, and pxf"],
            vec![],
        ),
        (
            "{\"name\":\"rcpac\",\"analysis\":\"tran\",\"timeStep\":1e-6,\
             \"stopTime\":1e-3,\"harmonics\":3}"
                .to_string(),
            vec!["'harmonics' is only supported for hb, pac, and pxf"],
            vec![],
        ),
        (
            "{\"name\":\"rcpac\",\"analysis\":\"pss\",\"period\":1e-3,\
             \"timeStep\":1e-6,\"harmonics\":3}"
                .to_string(),
            vec!["'harmonics' is only supported for hb, pac, and pxf"],
            vec![],
        ),
        (
            "{\"name\":\"rcpac\",\"analysis\":\"ac\",\"startFrequency\":300,\
             \"stopFrequency\":1700,\"points\":2,\"period\":1e-3}"
                .to_string(),
            vec!["'period' is only supported for pss, pss-auto, hb, pac, and pxf"],
            vec![],
        ),
        // Order pin: period is validated before harmonics.
        (
            "{\"name\":\"rcpac\",\"analysis\":\"pac\",\"startFrequency\":300,\
             \"stopFrequency\":1700,\"points\":2}"
                .to_string(),
            vec!["missing JSON number field 'period'"],
            vec!["harmonics"],
        ),
    ];
    let mut requests: Vec<String> = Vec::new();
    let mut expectations: Vec<(i64, Vec<&str>, Vec<&str>)> = Vec::new();
    for (index, (arguments, fragments, forbidden)) in cases.iter().enumerate() {
        requests.push(tool_call(index as u64 + 1, "simulate", arguments));
        expectations.push((-32602, fragments.clone(), forbidden.clone()));
    }
    // Well-formed pac (inputSource absent, empty, and explicit)
    // passes argument validation and reaches the -32003 check.
    for suffix in ["", ",\"inputSource\":\"\"", ",\"inputSource\":\"V_APROBE\""] {
        requests.push(tool_call(
            requests.len() as u64 + 1,
            "simulate",
            &base(suffix),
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
fn simulate_tools_list_advertises_pac_additively() {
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
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["analysis"], "{required:?}");
    // Annotations are unchanged by the additive pac schema.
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
    assert!(description.contains("pac"), "{description}");
    assert!(description.contains("periodic AC"), "{description}");
    assert!(description.contains("64"), "{description}");
    let _ = std::fs::remove_dir_all(root);
}
