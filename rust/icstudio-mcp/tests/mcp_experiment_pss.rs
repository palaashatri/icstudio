//! MCP `experiment.*` driven-PSS measure mode: the paired optional
//! `pssPeriod`/`pssTimeStep` arguments switch every measure/persist
//! evaluation from the operating point to driven PSS and measure the
//! endpoint (tau = T) node voltage, on the sine-RC fixture whose
//! steady state is analytic. Covers the analytic corners endpoint
//! (including the persisted `pss` manifest and the history
//! descriptor), Monte Carlo/yield spot shifts versus the operating
//! point, an optimize run converging to a finite objective, the
//! sensitivity gradient sign/magnitude, the unpaired/invalid
//! `-32602`-before-`-32003` validation matrix, saved-pair synthesis
//! equality with a direct call, and the TOOLS schemas.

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
        "icstudio-mcp-experiment-pss-{label}-{}-{}",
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
/// derivation in the `simulate` PSS tests.
fn analytic_endpoint(r: f64) -> f64 {
    let omega = 2.0 * std::f64::consts::PI * 1e3;
    let omega_tau = omega * r * 1e-6;
    let gain = 1.0 / (1.0 + omega_tau * omega_tau).sqrt();
    gain * (omega * 1e-3 - omega_tau.atan()).sin()
}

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
        "experiment-pss-demo",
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

const PSS_PAIR: &str = "\"pssPeriod\":1e-3,\"pssTimeStep\":2e-6";

#[test]
fn corners_pss_endpoint_matches_analytic_and_persists_pss_manifest() {
    let root = rcsine_project("corners");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // PSS corners first (its history entry is entries[0] below).
            tool_call(
                1,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\
                     \"measure\":\"out\",{PSS_PAIR},\"persist\":true}}"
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
    // Backward Euler at 500 steps per period (h/tau = 2e-3) tracks the
    // analytic endpoint well inside the 1e-2 band the `simulate` PSS
    // tests use.
    for (value, r) in values.iter().zip([1000.0, 2000.0]) {
        let exact = analytic_endpoint(r);
        assert!(
            (value - exact).abs() <= 1e-2,
            "r={r} endpoint {value} vs analytic {exact}"
        );
    }
    // Persisted runs are PSS runs: the manifest analysis is `pss`.
    let run_ids = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(run_ids.len(), 2);
    for run_id in run_ids {
        let run_id = run_id.as_str().expect("persisted run id");
        let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
            .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
        assert_eq!(stored.manifest().run_id, run_id);
        assert_eq!(stored.manifest().analysis, "pss");
    }
    // The operating-point sweep is the legacy measure: 0 at both values,
    // clearly shifted from the PSS endpoints.
    let op_values = corner_values(structured(&responses[1]));
    for (op, pss) in op_values.iter().zip(&values) {
        assert!(op.abs() <= 1e-9, "operating-point value {op}");
        assert!((pss - op).abs() > 0.05, "pss {pss} vs op {op}");
    }
    // The recorded inputHash is the legacy descriptor extended with the
    // PSS pair LAST (no temperature/model/supply present here).
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "rcsine",
        "rval",
        &["1k".to_string(), "2k".to_string()],
        "out",
    );
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"pssPeriod\":{},\"pssTimeStep\":{}}}",
        icstudio_project::experiment_history_number(1e-3),
        icstudio_project::experiment_history_number(2e-6)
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
        "pss-extended descriptor: {expected}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_and_yield_pss_spot_shift_vs_operating_point() {
    let root = rcsine_project("mc-yield");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let exact = analytic_endpoint(1000.0);
    let mc_args = |pss: bool| {
        format!(
            "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"seed\":7,\"samples\":3,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}]{} }}",
            if pss { format!(",{PSS_PAIR}") } else { String::new() }
        )
        .replace("} }", "}}")
    };
    let yield_args = |pss: bool| {
        format!(
            "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"seed\":7,\"samples\":4,\
             \"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":10}}}}],\
             \"spec\":{{\"low\":-0.17,\"high\":-0.14}}{} }}",
            if pss { format!(",{PSS_PAIR}") } else { String::new() }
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
    // Every PSS sample lands near the analytic endpoint at rval ~= 1000
    // (stddev 10 ohms moves the endpoint by far less than the band);
    // the operating-point samples measure 0, so the PSS shift is clear.
    let pss_samples = structured(&responses[0])
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(pss_samples.len(), 3);
    for sample in pss_samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null), "{sample:?}");
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - exact).abs() <= 0.02,
            "pss sample {value} vs analytic {exact}"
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
    // The spec window brackets the PSS endpoint but not the operating
    // point, so PSS yield is 1 and the legacy yield is 0.
    let pss_yield = structured(&responses[2]);
    assert_eq!(
        pss_yield.get("passing").and_then(JsonValue::as_i64),
        Some(4)
    );
    assert_eq!(
        pss_yield.get("yield").and_then(JsonValue::as_f64),
        Some(1.0),
        "{pss_yield:?}"
    );
    assert_eq!(
        pss_yield.get("failedMeasures").and_then(JsonValue::as_i64),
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
fn optimize_and_sensitivity_pss() {
    let root = rcsine_project("opt-sens");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // The endpoint at rval=2000 is the optimize target; the start is
    // rval=1000. The measured (backward-Euler) endpoint function is
    // monotone in rval, so the normalized-box minimizer converges to a
    // finite near-zero objective near 2000 ohms.
    let target = analytic_endpoint(2000.0);
    let responses = serve(
        &server,
        &[
            // A coarser PSS step (100 steps per period) keeps this
            // many-evaluation test fast in debug builds; the measured
            // endpoint function stays monotone in rval, so the optimum
            // and the finite-objective assertions are unaffected.
            tool_call(
                1,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"target\":{target},\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}}],\
                     \"pssPeriod\":1e-3,\"pssTimeStep\":1e-5,\"maxIterations\":250,\"tolerance\":1e-6}}"
                ),
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"rcsine\",\"measure\":\"out\",\"parameters\":[\"rval\"],{PSS_PAIR}}}"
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
    // (less negative), so the gradient is positive and the relative
    // sensitivity near -0.95 (analytic).
    let body = structured(&responses[1]);
    let nominal = body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .expect("nominal output");
    let exact = analytic_endpoint(1000.0);
    assert!(
        (nominal - exact).abs() <= 1e-2,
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
    assert!(
        (5e-5..=3e-4).contains(&gradient),
        "gradient {gradient} vs analytic ~1.48e-4 (body: {body:?})"
    );
    let value = entry
        .get("value")
        .and_then(JsonValue::as_f64)
        .expect("entry value");
    assert!(
        (-1.4..=-0.6).contains(&value),
        "relative sensitivity {value} vs analytic ~-0.95 (body: {body:?})"
    );
    assert_eq!(entry.get("nonFinite"), Some(&JsonValue::Bool(false)));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pss_pair_validation_is_32602_before_the_active_project_check_on_all_kinds() {
    let unconfigured = McpServer::new(unique_temp("unconfigured"), None);
    // Otherwise-valid argument objects per kind (the pair suffix is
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
    // (suffix, expected -32602 message fragment): unpaired naming the
    // missing partner first, then each field's positive-finite refusal.
    let cases: [(&str, &str); 6] = [
        (",\"pssPeriod\":1e-3", "pssTimeStep"),
        (",\"pssTimeStep\":2e-6", "pssPeriod"),
        (",\"pssPeriod\":0,\"pssTimeStep\":2e-6", "pssPeriod"),
        (",\"pssPeriod\":1e-3,\"pssTimeStep\":null", "pssTimeStep"),
        (",\"pssPeriod\":\"1ms\",\"pssTimeStep\":2e-6", "pssPeriod"),
        (",\"pssPeriod\":1e-3,\"pssTimeStep\":1e999", "pssTimeStep"),
    ];
    let mut requests = Vec::new();
    let mut expectations: Vec<(i64, &str)> = Vec::new();
    let mut id = 0u64;
    for (tool, base) in &bases {
        for (suffix, fragment) in &cases {
            id += 1;
            requests.push(tool_call(id, tool, &format!("{base}{suffix}}}")));
            expectations.push((-32602, fragment));
        }
        // A well-formed pair passes argument validation and reaches
        // the active-project check.
        id += 1;
        requests.push(tool_call(id, tool, &format!("{base},{PSS_PAIR}}}")));
        expectations.push((-32003, "ICSTUDIO_ACTIVE_PROJECT"));
    }
    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), expectations.len());
    for (response, (code, fragment)) in responses.iter().zip(&expectations) {
        assert_eq!(error_code(response), *code, "{response:?}");
        assert!(
            error_message(response).contains(fragment),
            "{}",
            error_message(response)
        );
    }
}

#[test]
fn saved_pss_pair_run_equals_direct_and_unpaired_is_refused() {
    let root = rcsine_project("saved");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let direct_args = format!(
        "{{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",{PSS_PAIR},\"persist\":true}}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &direct_args),
            tool_call(
                2,
                "experiment.save",
                &format!(
                    "{{\"name\":\"pss-corners\",\"spec\":{{\"kind\":\"corners\",\"spec\":\
                     {{\"schematic\":\"rcsine\",\"param\":\"rval\",\"values\":[\"1k\"],\
                     \"measure\":\"out\",{PSS_PAIR},\"persist\":true}}}}}}"
                ),
            ),
            tool_call(3, "experiment.run", "{\"name\":\"pss-corners\"}"),
        ],
    );
    let direct = structured(&responses[0]).clone();
    let saved_run = structured(&responses[2]);
    assert_eq!(
        saved_run, &direct,
        "saved PSS run differs from the direct PSS call"
    );
    // The persisted run both calls produced is a `pss` manifest run.
    let run_id = saved_run
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array")[0]
        .as_str()
        .expect("persisted run id");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
        .unwrap_or_else(|error| panic!("open persisted run {run_id}: {error:?}"));
    assert_eq!(stored.manifest().analysis, "pss");

    // An unpaired pair is refused either at save (the store validator,
    // -32602 naming the missing partner) or, if a spec file carrying it
    // is placed on disk directly, at run (store open / synthesis,
    // naming the missing partner). Accept either refusal point.
    let unpaired_spec = "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcsine\",\
                         \"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",\
                         \"pssPeriod\":1e-3}}";
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "experiment.save",
            &format!("{{\"name\":\"pss-unpaired\",\"spec\":{unpaired_spec}}}"),
        )],
    );
    let save_response = &responses[0];
    if save_response.get("error").is_some() {
        assert_eq!(error_code(save_response), -32602, "{save_response:?}");
        assert!(
            error_message(save_response).contains("pssTimeStep"),
            "{}",
            error_message(save_response)
        );
    } else {
        // The save accepted it (no store-side pair validation); the run
        // must then refuse it by name and persist nothing new.
        let responses = serve(
            &server,
            &[tool_call(
                5,
                "experiment.run",
                "{\"name\":\"pss-unpaired\"}",
            )],
        );
        assert!(
            error_message(&responses[0]).contains("pssTimeStep"),
            "{:?}",
            responses[0]
        );
    }

    // A hand-written unpaired spec file is refused at run time naming
    // the missing partner (validator at store open, or synthesis),
    // before any simulation.
    let experiments = root.join(".icstudio/experiments");
    std::fs::create_dir_all(&experiments).unwrap();
    std::fs::write(
        experiments.join("pss-handwritten.json"),
        "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"rcsine\",\"param\":\"rval\",\
         \"values\":[\"1k\"],\"measure\":\"out\",\"pssPeriod\":1e-3}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            6,
            "experiment.run",
            "{\"name\":\"pss-handwritten\"}",
        )],
    );
    let code = error_code(&responses[0]);
    assert!(
        code == -32001 || code == -32602,
        "code {code}: {:?}",
        responses[0]
    );
    assert!(
        error_message(&responses[0]).contains("pssTimeStep"),
        "{}",
        error_message(&responses[0])
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_tools_list_the_pss_properties() {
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
        let schema = tool.get("inputSchema").expect("inputSchema");
        let properties = schema.get("properties").expect("properties");
        for field in ["pssPeriod", "pssTimeStep"] {
            let property = properties
                .get(field)
                .unwrap_or_else(|| panic!("{name} {field} property"));
            assert_eq!(
                property.get("type").and_then(JsonValue::as_str),
                Some("number"),
                "{name} {field}: {property:?}"
            );
        }
        let required: Vec<&str> = schema
            .get("required")
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(JsonValue::as_str)
            .collect();
        assert!(!required.contains(&"pssPeriod"), "{name}: {required:?}");
        assert!(!required.contains(&"pssTimeStep"), "{name}: {required:?}");
        let description = tool
            .get("description")
            .and_then(JsonValue::as_str)
            .expect("description");
        assert!(description.contains("pssPeriod"), "{name}: {description}");
        assert!(description.contains("pssTimeStep"), "{name}: {description}");
    }
    let _ = std::fs::remove_dir_all(root);
}
