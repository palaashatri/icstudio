//! MCP typed-name resolution unification (audit F3): a caller may
//! name a schematic instance (`V1`, `APROBE`) instead of its
//! flattened bound element name (`V_V1`, `V_APROBE`) everywhere a
//! source name is accepted -- `simulate` DC `source`, Noise
//! `inputSource`, the PAC/PXF probes and the PNoise referral
//! probe, on both the plain schematic branch and the
//! `parameters`-override branch -- and the `experiment.*` arms
//! resolve through the same shared helper. Exact bound names keep
//! working byte-identically (typed and flattened spellings fold
//! the same run id); an ambiguous typed name (the same leaf name
//! under two nested subcircuit instances) is the shared named
//! `-32001` resolution error on `simulate` and `experiment.corners`;
//! an unmatched name passes through verbatim to the core's named
//! unknown-source refusal on both surfaces.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-typed-names-{label}-{}-{}",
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

fn run_id(body: &JsonValue) -> &str {
    body.get("runId")
        .and_then(JsonValue::as_str)
        .unwrap_or_else(|| panic!("runId in {body:?}"))
}

/// Stored divider schematic (the `mcp_experiment_dc` fixture):
/// `V1` (1 V) drives `in`; `R1` takes `rval` (default `1k`), `R2`
/// takes `r2val` (`1k`), dividing onto `out`.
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

/// The `mcp_simulate_pac` sine-RC fixture: `APROBE` (bound as
/// `V_APROBE`) is a distinct zero-volt probe in series between
/// `lo` and `in`, `ZLO` is the 1 kHz sine LO, `R1` takes `rval`,
/// `C1` is 1 uF.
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

/// Leaf cell carrying one voltage source named `VSRC` between its
/// two ports -- instantiated twice below so the leaf name is
/// ambiguous once flattened.
fn cell() -> Schematic {
    Schematic::new("cell")
        .unwrap()
        .with_port("pp")
        .unwrap()
        .with_port("nn")
        .unwrap()
        .with_instance(
            Instance::primitive("VSRC", DeviceKind::VoltageSource, nets(&["pp", "nn"]), "1")
                .unwrap(),
        )
        .unwrap()
}

/// Ambiguous-top schematic: two instances (`X1`, `X2`) of `cell`
/// drive `n1`/`n2` against ground; `R1` (parameter `rval`) and
/// `R2` divide onto `out`. The typed leaf name `VSRC` matches two
/// flattened bound sources.
fn ambtop() -> Schematic {
    Schematic::new("ambtop")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_instance(Instance::subcircuit("X1", "cell", nets(&["n1", "0"])).unwrap())
        .unwrap()
        .with_instance(Instance::subcircuit("X2", "cell", nets(&["n2", "0"])).unwrap())
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["n1", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["n2", "out"]), "1k").unwrap(),
        )
        .unwrap()
}

fn project(label: &str, schematics: &[Schematic]) -> PathBuf {
    let root = unique_temp(label);
    icstudio_project::ProjectStore::create(
        &root,
        "typed-names-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    for schematic in schematics {
        let saved = SchematicStore::save(&root, 0, schematic).unwrap();
        assert_eq!(saved.revision(), 1, "{}", schematic.name());
    }
    root
}

fn dc_args(source: &str, extra: &str) -> String {
    format!(
        "{{\"name\":\"divider\",\"analysis\":\"dc\",\"source\":\"{source}\",\
         \"start\":0,\"stop\":2,\"step\":0.5{extra}}}"
    )
}

#[test]
fn simulate_dc_typed_source_matches_flattened_run_id() {
    let root = project("dc", &[divider()]);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "simulate", &dc_args("V_V1", "")),
            tool_call(2, "simulate", &dc_args("V1", "")),
            // Unmatched: verbatim pass-through to the core refusal.
            tool_call(3, "simulate", &dc_args("NOPE", "")),
        ],
    );
    let bound = structured(&responses[0]);
    let typed = structured(&responses[1]);
    eprintln!(
        "dc bound runId={} typed runId={}",
        run_id(bound),
        run_id(typed)
    );
    assert_eq!(
        bound.get("analysis").and_then(JsonValue::as_str),
        Some("dc")
    );
    assert_eq!(
        run_id(typed),
        run_id(bound),
        "typed 'V1' and flattened 'V_V1' must fold the same run id"
    );
    assert_eq!(error_code(&responses[2]), -32001, "{:?}", responses[2]);
    assert_eq!(
        error_message(&responses[2]),
        "unknown independent source 'NOPE'",
        "unmatched dc source must reach the core refusal, not a resolution error"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn simulate_noise_typed_input_source_matches_flattened_run_id() {
    let root = project("noise", &[divider()]);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let noise_args = |source: &str| {
        format!(
            "{{\"name\":\"divider\",\"analysis\":\"noise\",\"startFrequency\":100,\
             \"stopFrequency\":1000,\"points\":2,\"outputNode\":\"out\",\
             \"inputSource\":\"{source}\"}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "simulate", &noise_args("V_V1")),
            tool_call(2, "simulate", &noise_args("V1")),
            tool_call(3, "simulate", &noise_args("NOPE")),
        ],
    );
    let bound = structured(&responses[0]);
    let typed = structured(&responses[1]);
    eprintln!(
        "noise bound runId={} typed runId={}",
        run_id(bound),
        run_id(typed)
    );
    assert_eq!(
        bound.get("analysis").and_then(JsonValue::as_str),
        Some("noise")
    );
    assert_eq!(
        run_id(typed),
        run_id(bound),
        "typed noise 'V1' and flattened 'V_V1' must fold the same run id"
    );
    assert_eq!(error_code(&responses[2]), -32001, "{:?}", responses[2]);
    assert!(
        error_message(&responses[2]).contains("unknown independent source 'NOPE'"),
        "unmatched noise inputSource must reach the core refusal: {}",
        error_message(&responses[2])
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn parameters_branch_typed_sources_match_plain_branch_run_ids() {
    let root = project("params", &[divider(), rcpac()]);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let pac_args = |source: &str, extra: &str| {
        format!(
            "{{\"name\":\"rcpac\",\"analysis\":\"pac\",\"period\":1e-3,\"harmonics\":3,\
             \"inputSource\":\"{source}\",\"startFrequency\":300,\"stopFrequency\":1700,\
             \"points\":2{extra}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            // Plain branch, flattened and typed spellings.
            tool_call(1, "simulate", &pac_args("V_APROBE", "")),
            tool_call(2, "simulate", &pac_args("APROBE", "")),
            // Parameters branch (same effective values), typed.
            tool_call(
                3,
                "simulate",
                &pac_args("APROBE", ",\"parameters\":{\"rval\":\"1k\"}"),
            ),
            // Parameters branch, typed DC source on the divider.
            tool_call(4, "simulate", &dc_args("V_V1", "")),
            tool_call(
                5,
                "simulate",
                &dc_args("V1", ",\"parameters\":{\"rval\":\"1k\"}"),
            ),
            // Parameters branch, unmatched PAC probe: core refusal.
            tool_call(
                6,
                "simulate",
                &pac_args("NOPE", ",\"parameters\":{\"rval\":\"1k\"}"),
            ),
        ],
    );
    let plain_bound = structured(&responses[0]);
    let plain_typed = structured(&responses[1]);
    let params_typed = structured(&responses[2]);
    eprintln!(
        "pac plain-bound runId={} plain-typed runId={} params-typed runId={}",
        run_id(plain_bound),
        run_id(plain_typed),
        run_id(params_typed)
    );
    assert_eq!(run_id(plain_typed), run_id(plain_bound));
    assert_eq!(
        run_id(params_typed),
        run_id(plain_bound),
        "parameters-branch typed pac must fold the plain-branch run id"
    );
    assert_eq!(
        params_typed
            .get("pac")
            .and_then(|pac| pac.get("inputSource"))
            .and_then(JsonValue::as_str),
        Some("V_APROBE"),
        "{params_typed:?}"
    );
    let dc_plain = structured(&responses[3]);
    let dc_params = structured(&responses[4]);
    eprintln!(
        "dc plain-bound runId={} params-typed runId={}",
        run_id(dc_plain),
        run_id(dc_params)
    );
    assert_eq!(
        run_id(dc_params),
        run_id(dc_plain),
        "parameters-branch typed dc must fold the plain-branch run id"
    );
    assert_eq!(error_code(&responses[5]), -32001, "{:?}", responses[5]);
    assert_eq!(
        error_message(&responses[5]),
        "unknown independent source 'NOPE'",
        "unmatched parameters-branch pac probe must reach the core refusal"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn ambiguous_typed_name_is_named_on_simulate_and_experiment_corners() {
    let root = project("ambiguous", &[cell(), ambtop()]);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let amb_dc = |extra: &str| {
        format!(
            "{{\"name\":\"ambtop\",\"analysis\":\"dc\",\"source\":\"VSRC\",\
             \"start\":0,\"stop\":2,\"step\":0.5{extra}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            // Plain-branch simulate: ambiguous DC source.
            tool_call(1, "simulate", &amb_dc("")),
            // Parameters-branch simulate: same ambiguity.
            tool_call(2, "simulate", &amb_dc(",\"parameters\":{\"rval\":\"1k\"}")),
            // experiment.corners: ambiguous DC quad source.
            tool_call(
                3,
                "experiment.corners",
                "{\"schematic\":\"ambtop\",\"param\":\"rval\",\"values\":[\"1k\"],\
                 \"measure\":\"out\",\"dcSource\":\"VSRC\",\"dcStart\":0,\"dcStop\":2,\
                 \"dcStep\":0.5}",
            ),
            // experiment.corners: unmatched DC quad source passes
            // through to the core refusal in the corner error slot.
            tool_call(
                4,
                "experiment.corners",
                "{\"schematic\":\"ambtop\",\"param\":\"rval\",\"values\":[\"1k\"],\
                 \"measure\":\"out\",\"dcSource\":\"NOPE\",\"dcStart\":0,\"dcStop\":2,\
                 \"dcStep\":0.5}",
            ),
        ],
    );
    for index in [0usize, 1, 2] {
        let response = &responses[index];
        assert_eq!(error_code(response), -32001, "{response:?}");
        let message = error_message(response);
        eprintln!("ambiguous[{index}] message: {message}");
        assert!(
            message.starts_with("ambiguous independent source 'VSRC'"),
            "{message}"
        );
        assert!(message.contains("X1/VSRC"), "{message}");
        assert!(message.contains("X2/VSRC"), "{message}");
    }
    // Unmatched on the experiment surface: the core refusal in the
    // per-corner error slot, exactly as before (not a resolution
    // error, and the tool call itself still succeeds).
    let body = structured(&responses[3]);
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(1));
    let corners = body
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    assert_eq!(corners.len(), 1);
    let error = corners[0]
        .get("error")
        .and_then(JsonValue::as_str)
        .expect("corner error");
    eprintln!("experiment unmatched corner error: {error}");
    assert!(
        error.contains("unknown independent source 'NOPE'"),
        "{error}"
    );
    assert!(!error.contains("ambiguous"), "{error}");
    let _ = std::fs::remove_dir_all(root);
}
