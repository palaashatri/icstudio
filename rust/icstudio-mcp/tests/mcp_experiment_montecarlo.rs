//! MCP `experiment.montecarlo`: deterministic Monte Carlo samples over a
//! stored divider, the summary statistics, per-sample failures, strict
//! variation validation, and the documented error codes (`-32602` invalid
//! arguments, `-32001` unknown schematic, `-32003` no active project).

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

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-experiment-montecarlo-{}-{}",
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

fn serve_raw(server: &McpServer, requests: &[String]) -> String {
    let input = format!("{}\n", requests.join("\n"));
    let mut output = Vec::new();
    server
        .serve(&mut Cursor::new(input.into_bytes()), &mut output)
        .unwrap();
    String::from_utf8(output).unwrap()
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

/// V1 drives `in`; R1/R2 divide it onto `out`, taking their values from the
/// schematic parameters `rval`/`r2val` (both `1k`): varying `rval` uniformly
/// over absolute ohms (1000 to 3000) against the fixed 1k `r2val` moves the
/// output through `1000 / (rval + 1000)` of the 1 V input.
fn parameterized_divider() -> Schematic {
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

/// An openable project holding the parameterized divider at revision 1.
fn parameterized_divider_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "montecarlo-divider-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

#[test]
fn montecarlo_uniform_variation_seed42_matches_direct_draws_and_analytic_values() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = r#"{"schematic":"divider","measure":"out","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#;
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.montecarlo", arguments),
            tool_call(2, "experiment.montecarlo", arguments),
        ],
    );
    // Determinism: the same seed twice produces identical structured JSON.
    assert_eq!(structured(&responses[0]), structured(&responses[1]));

    let body = structured(&responses[0]);
    assert_eq!(
        body.get("schematic").and_then(JsonValue::as_str),
        Some("divider")
    );
    assert_eq!(body.get("measure").and_then(JsonValue::as_str), Some("out"));
    assert_eq!(body.get("seed").and_then(JsonValue::as_i64), Some(42));
    assert_eq!(
        body.get("algorithm").and_then(JsonValue::as_str),
        Some(icstudio_experiment::MONTE_CARLO_ALGORITHM_VERSION)
    );
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
    // Without `persist` the output is the legacy shape: no `persistedRuns`.
    assert!(body.get("persistedRuns").is_none());

    // The direct Monte Carlo draws for the same seed and variation.
    let draws = icstudio_experiment::MonteCarlo {
        seed: 42,
        samples: 4,
        variations: vec![icstudio_experiment::Variation {
            parameter: "rval".to_string(),
            distribution: icstudio_experiment::Distribution::Uniform {
                low: 1000.0,
                high: 3000.0,
            },
        }],
    }
    .samples();

    let samples = body
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(samples.len(), 4);
    let mut values = Vec::new();
    for (index, sample) in samples.iter().enumerate() {
        assert_eq!(
            sample.get("index").and_then(JsonValue::as_i64),
            Some(index as i64)
        );
        assert_eq!(sample.get("error"), Some(&JsonValue::Null));
        let drawn = sample
            .get("parameters")
            .and_then(|parameters| parameters.get("rval"))
            .and_then(JsonValue::as_f64)
            .expect("drawn rval");
        let expected_draw = draws[index]["rval"];
        assert!(
            (drawn - expected_draw).abs() <= 1e-9 * expected_draw.abs().max(1.0),
            "sample {index} parameter {drawn}, expected {expected_draw}"
        );
        assert!((1000.0..=3000.0).contains(&drawn), "draw {drawn}");
        // Analytic divider: R2 is the fixed 1k, so Vout = 1000 / (rval + 1000).
        let expected_value = 1000.0 / (expected_draw + 1000.0);
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - expected_value).abs() < 1e-6,
            "sample {index} value {value}, expected {expected_value}"
        );
        values.push(value);
    }

    // The summary is exactly the direct summary of the returned values.
    let expected_summary =
        icstudio_experiment::Summary::from_measurements(&values).expect("direct summary");
    let actual_summary = body.get("summary").expect("summary object");
    assert_eq!(
        actual_summary.get("count").and_then(JsonValue::as_i64),
        Some(expected_summary.count as i64)
    );
    for (field, expected) in [
        ("mean", expected_summary.mean),
        ("stddev", expected_summary.stddev),
        ("min", expected_summary.min),
        ("max", expected_summary.max),
        ("p05", expected_summary.p05),
        ("p50", expected_summary.p50),
        ("p95", expected_summary.p95),
    ] {
        let actual = actual_summary
            .get(field)
            .and_then(JsonValue::as_f64)
            .expect("summary field");
        assert!(
            (actual - expected).abs() <= 1e-12,
            "{field}: {actual} vs {expected}"
        );
    }

    // Nothing was persisted, and the stored schematic is untouched.
    assert!(!root.join(".icstudio/results").exists());
    let stored = SchematicStore::open(&root, "divider").unwrap();
    assert_eq!(stored.revision(), 1);
    assert_eq!(
        stored.parameters().get("rval").map(String::as_str),
        Some("1k")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_normal_variation_with_zero_stddev_is_constant() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.montecarlo",
            r#"{"schematic":"divider","measure":"out","seed":7,"samples":2,"variations":[{"parameter":"rval","normal":{"mean":2000,"stddev":0}}]}"#,
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
    let samples = body
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(samples.len(), 2);
    for sample in samples {
        assert_eq!(sample.get("error"), Some(&JsonValue::Null));
        let drawn = sample
            .get("parameters")
            .and_then(|parameters| parameters.get("rval"))
            .and_then(JsonValue::as_f64)
            .expect("drawn rval");
        assert_eq!(drawn, 2000.0);
        let value = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        assert!(
            (value - 1.0 / 3.0).abs() < 1e-6,
            "sample value {value}, expected 1/3"
        );
    }
    let summary = body.get("summary").expect("summary object");
    assert_eq!(summary.get("count").and_then(JsonValue::as_i64), Some(2));
    let mean = summary
        .get("mean")
        .and_then(JsonValue::as_f64)
        .expect("summary mean");
    assert!((mean - 1.0 / 3.0).abs() < 1e-6, "summary mean {mean}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_unknown_measure_node_fails_every_sample_without_summary() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.montecarlo",
            r#"{"schematic":"divider","measure":"missing-node","seed":42,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
        )],
    );
    // Structured partial results are the contract (the CLI exits 0 too):
    // the tool call succeeds with per-sample errors.
    let body = structured(&responses[0]);
    let samples = body
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(samples.len(), 3);
    for sample in samples {
        assert_eq!(sample.get("value"), Some(&JsonValue::Null));
        let error = sample
            .get("error")
            .and_then(JsonValue::as_str)
            .expect("sample error");
        assert!(error.contains("missing-node"), "{error}");
        assert!(error.contains("divider"), "{error}");
        assert!(error.contains("available:"), "{error}");
        // The drawn parameters are still reported beside the failure.
        assert!(
            sample
                .get("parameters")
                .and_then(|parameters| parameters.get("rval"))
                .and_then(JsonValue::as_f64)
                .is_some()
        );
    }
    assert_eq!(body.get("summary"), Some(&JsonValue::Null));
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(3));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_rejects_an_undeclared_parameter_naming_the_declared_ones() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "experiment.montecarlo",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"nope","uniform":{"low":1000,"high":3000}}]}"#,
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    let message = error_message(&responses[0]);
    assert!(message.contains("nope"), "{message}");
    assert!(message.contains("divider"), "{message}");
    assert!(message.contains("declared parameters"), "{message}");
    assert!(message.contains("rval"), "{message}");
    assert!(message.contains("r2val"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_rejects_bad_variation_shapes() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = [
        // Unknown flat `kind` discriminator.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","kind":"normal","mean":1000,"stddev":100}]}"#,
        // Unknown distribution key.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","lognormal":{"mean":1,"sigma":1}}]}"#,
        // Both distributions.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","normal":{"mean":1000,"stddev":100},"uniform":{"low":1000,"high":3000}}]}"#,
        // Neither distribution.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval"}]}"#,
        // Missing distribution numbers.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","normal":{"mean":1000}}]}"#,
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000}}]}"#,
        // Non-finite number (1e999 overflows f64).
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1e999,"high":3000}}]}"#,
        // Non-number distribution value.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","normal":{"mean":"1000","stddev":100}}]}"#,
        // Duplicate parameter.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}},{"parameter":"rval","normal":{"mean":1000,"stddev":100}}]}"#,
        // Empty and missing parameter names.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"","uniform":{"low":1000,"high":3000}}]}"#,
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"uniform":{"low":1000,"high":3000}}]}"#,
        // Non-object variation entry.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[42]}"#,
        // Empty `variations` array and missing/wrong-typed `variations`.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[]}"#,
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2}"#,
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":"rval=uniform(1000,3000)"}"#,
        // Unknown field inside the distribution object.
        r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","normal":{"mean":1000,"stddev":100,"extra":1}}]}"#,
        // Empty strings for the other required fields.
        r#"{"schematic":"","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
        r#"{"schematic":"divider","measure":"","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "experiment.montecarlo", arguments))
        .collect();
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), requests.len());
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    // The named errors carry the offending shape.
    assert!(
        error_message(&responses[0]).contains("kind"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[2]).contains("exactly one"),
        "{}",
        error_message(&responses[2])
    );
    assert!(
        error_message(&responses[6]).contains("finite"),
        "{}",
        error_message(&responses[6])
    );
    let duplicate = error_message(&responses[8]);
    assert!(duplicate.contains("duplicate"), "{duplicate}");
    assert!(duplicate.contains("rval"), "{duplicate}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_rejects_bad_seed_and_samples() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let variations = r#"[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]"#;
    let arguments = [
        // `samples` out of range, non-integer, negative, wrong-typed, missing.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":0,\"variations\":{variations}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":257,\"variations\":{variations}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2.5,\"variations\":{variations}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":-1,\"variations\":{variations}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":\"4\",\"variations\":{variations}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"variations\":{variations}}}"
        ),
        // `seed` negative, float, wrong-typed, missing.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":-1,\"samples\":2,\"variations\":{variations}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":1.5,\"samples\":2,\"variations\":{variations}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":\"42\",\"samples\":2,\"variations\":{variations}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"samples\":2,\"variations\":{variations}}}"
        ),
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(30 + index as u64, "experiment.montecarlo", arguments))
        .collect();
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), requests.len());
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    // The range errors name the bound.
    for index in [0, 1] {
        let message = error_message(&responses[index]);
        assert!(message.contains("samples"), "{message}");
        assert!(message.contains("256"), "{message}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_unknown_schematic_is_a_named_runtime_error() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "experiment.montecarlo",
            r#"{"schematic":"missing","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("unknown schematic 'missing'"), "{message}");
    assert!(message.contains("divider"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_requires_an_active_project_after_argument_validation() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[
            tool_call(
                5,
                "experiment.montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
            ),
            // Invalid arguments are reported before the missing project,
            // matching the precedence of `experiment.corners` and `simulate`.
            tool_call(
                6,
                "experiment.montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":0,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]}"#,
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32602);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_persist_stores_each_successful_sample_and_reports_persisted_runs() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let raw = serve_raw(
        &server,
        &[tool_call(
            1,
            "experiment.montecarlo",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":true}"#,
        )],
    );
    // `persistedRuns` sits immediately after `failed`, as in the CLI output.
    assert!(
        raw.contains("\"failed\":0,\"persistedRuns\":["),
        "persistedRuns placement: {raw}"
    );
    let response = parse(raw.lines().next().expect("one response line")).unwrap();
    let body = structured(&response);
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));

    let samples = body
        .get("samples")
        .and_then(JsonValue::as_array)
        .expect("samples array");
    assert_eq!(samples.len(), 3);
    let persisted = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    // One persisted run id per sample, in draw order.
    assert_eq!(persisted.len(), samples.len());
    let run_ids: Vec<String> = persisted
        .iter()
        .map(|run| run.as_str().expect("persisted run id").to_string())
        .collect();
    let mut distinct = run_ids.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 3, "run ids: {run_ids:?}");

    // Every persisted run is an ordinary result-store run whose `out`
    // signal equals its sample value.
    for (sample, run_id) in samples.iter().zip(&run_ids) {
        let expected = sample
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("sample value");
        let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
            .expect("persisted sample run opens");
        assert_eq!(stored.manifest().run_id, *run_id);
        let signal = stored.signals().get("out").expect("out signal");
        assert_eq!(signal.values.len(), 1);
        assert!(
            (signal.values[0] - expected).abs() < 1e-6,
            "run {run_id} out {} vs sample {expected}",
            signal.values[0]
        );
    }
    let mut listed = ResultStore::list(&root.join(".icstudio/results")).unwrap();
    listed.sort();
    assert_eq!(listed, distinct);

    // The stored schematic itself is untouched by the persisted samples.
    let stored_schematic = SchematicStore::open(&root, "divider").unwrap();
    assert_eq!(stored_schematic.revision(), 1);

    // An explicit `persist:false` afterwards reports no `persistedRuns`
    // key and stores nothing new (the legacy byte-identical shape).
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.montecarlo",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":false}"#,
        )],
    );
    let body = structured(&responses[0]);
    assert!(body.get("persistedRuns").is_none());
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
    let mut listed_after = ResultStore::list(&root.join(".icstudio/results")).unwrap();
    listed_after.sort();
    assert_eq!(listed_after, distinct);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_persist_with_unknown_measure_node_returns_all_nulls_and_stores_nothing() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.montecarlo",
            r#"{"schematic":"divider","measure":"missing-node","seed":42,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":true}"#,
        )],
    );
    // Structured partial results, as without persist: the tool succeeds,
    // every sample fails on the measure probe, and no run is stored.
    let body = structured(&responses[0]);
    assert_eq!(body.get("summary"), Some(&JsonValue::Null));
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(3));
    let persisted = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted.len(), 3);
    assert!(
        persisted.iter().all(|run| *run == JsonValue::Null),
        "persistedRuns: {persisted:?}"
    );
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_persist_wrong_type_is_invalid_before_the_active_project_check() {
    let root = parameterized_divider_project();
    // Wrong-typed `persist` is a `-32602` even with no active project.
    let unconfigured = McpServer::new(root.clone(), None);
    let responses = serve(
        &unconfigured,
        &[tool_call(
            1,
            "experiment.montecarlo",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":"yes"}"#,
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);

    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                2,
                "experiment.montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":1}"#,
            ),
            tool_call(
                3,
                "experiment.montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":null}"#,
            ),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_tool_list_entry_mirrors_the_simulate_annotations() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[r#"{"jsonrpc":"2.0","id":7,"method":"tools/list","params":{}}"#.to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let find = |name: &str| {
        tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some(name))
            .unwrap_or_else(|| panic!("{name} tool"))
    };
    let montecarlo = find("experiment.montecarlo");
    let simulate = find("simulate");
    let corners = find("experiment.corners");
    // The annotations mirror `experiment.corners` exactly, but not
    // `simulate`: a completed run appends one history line, so the
    // experiment run tools are not read-only.
    assert_eq!(
        simulate.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(montecarlo.get("annotations"), corners.get("annotations"));
    let annotations = montecarlo.get("annotations").expect("annotations");
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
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

    // The description documents the chosen variation shape.
    let description = montecarlo
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    assert!(description.contains("uniform:{low,high}"), "{description}");
    assert!(
        description.contains("normal:{mean,stddev}"),
        "{description}"
    );
    assert!(description.contains("persistedRuns"), "{description}");

    // The schema requires all five arguments, bounds `samples` to the
    // same 256 cap the handler enforces, and describes the variation
    // objects.
    let schema = montecarlo.get("inputSchema").expect("inputSchema");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        required,
        ["schematic", "measure", "seed", "samples", "variations"]
    );
    let properties = schema.get("properties").expect("properties");
    let samples = properties.get("samples").expect("samples property");
    assert_eq!(
        samples.get("type").and_then(JsonValue::as_str),
        Some("integer")
    );
    assert_eq!(samples.get("minimum").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(
        samples.get("maximum").and_then(JsonValue::as_i64),
        Some(256)
    );
    let seed = properties.get("seed").expect("seed property");
    assert_eq!(
        seed.get("type").and_then(JsonValue::as_str),
        Some("integer")
    );
    let variations = properties.get("variations").expect("variations property");
    assert_eq!(
        variations.get("type").and_then(JsonValue::as_str),
        Some("array")
    );
    assert_eq!(
        variations.get("minItems").and_then(JsonValue::as_i64),
        Some(1)
    );
    let items = variations.get("items").expect("variations items");
    assert_eq!(
        items.get("type").and_then(JsonValue::as_str),
        Some("object")
    );
    let item_properties = items.get("properties").expect("variation item properties");
    for distribution in ["parameter", "normal", "uniform"] {
        assert!(
            item_properties.get(distribution).is_some(),
            "variation items missing '{distribution}'"
        );
    }
    let required_of = |name: &str| -> Vec<String> {
        item_properties
            .get(name)
            .and_then(|property| property.get("required"))
            .and_then(JsonValue::as_array)
            .expect("required array")
            .iter()
            .filter_map(|value| value.as_str().map(str::to_string))
            .collect()
    };
    assert_eq!(required_of("normal"), ["mean", "stddev"]);
    assert_eq!(required_of("uniform"), ["low", "high"]);
    // `persist` is an optional boolean (not required), documented with
    // the measure-first semantics.
    let persist = properties.get("persist").expect("persist property");
    assert_eq!(
        persist.get("type").and_then(JsonValue::as_str),
        Some("boolean")
    );
    assert_eq!(persist.get("default"), Some(&JsonValue::Bool(false)));
    let persist_description = persist
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("persist description");
    assert!(
        persist_description.contains("persistedRuns"),
        "{persist_description}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_temperature_celsius_values_invariant_but_persisted_runs_differ() {
    // Honest bound: this tool pins open_demo_level1 (no temperature
    // dependence), so measured values are invariant; only persisted run
    // identity (and the history descriptor, tested in the history file)
    // changes when `temperatureCelsius` is present.
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":true}"#,
            ),
            tool_call(
                2,
                "experiment.montecarlo",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"persist":true,"temperatureCelsius":125}"#,
            ),
        ],
    );
    let absent = structured(&responses[0]).clone();
    let hot = structured(&responses[1]).clone();
    for body in [&absent, &hot] {
        assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
        assert!(body.get("temperatureCelsius").is_none(), "{body:?}");
    }
    assert_eq!(hot.get("samples"), absent.get("samples"));
    assert_eq!(hot.get("summary"), absent.get("summary"));
    assert_ne!(
        hot.get("persistedRuns"),
        absent.get("persistedRuns"),
        "a present temperatureCelsius must fold into the persisted run identity"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_temperature_celsius_rejects_bad_values_before_the_active_project_check() {
    let root = parameterized_divider_project();
    let unconfigured = McpServer::new(root.clone(), None);
    let bad_temperatures = ["-300", "-273.15", "\"hot\"", "1e999", "null"];
    let mut requests: Vec<String> = bad_temperatures
        .iter()
        .enumerate()
        .map(|(index, temperature)| {
            tool_call(
                10 + index as u64,
                "experiment.montecarlo",
                &format!(
                    "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                     \"variations\":[{{\"parameter\":\"rval\",\"uniform\":{{\"low\":1000,\"high\":3000}}}}],\
                     \"temperatureCelsius\":{temperature}}}"
                ),
            )
        })
        .collect();
    requests.push(tool_call(
        99,
        "experiment.montecarlo",
        "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
         \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
         \"temperatureCelsius\":125}",
    ));
    let responses = serve(&unconfigured, &requests);
    assert_eq!(responses.len(), requests.len());
    for (index, response) in responses[..responses.len() - 1].iter().enumerate() {
        assert_eq!(
            error_code(response),
            -32602,
            "response {index}: {response:?}"
        );
        let message = error_message(response);
        assert!(
            message.contains("temperatureCelsius"),
            "bad temperature {}: {message}",
            bad_temperatures[index]
        );
    }
    assert_eq!(error_code(&responses[responses.len() - 1]), -32003);
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn montecarlo_tool_list_entry_advertises_temperature_celsius() {
    let root = unique_temp();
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
    let montecarlo = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("experiment.montecarlo"))
        .expect("experiment.montecarlo tool");
    let schema = montecarlo.get("inputSchema").expect("inputSchema");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        required,
        ["schematic", "measure", "seed", "samples", "variations"]
    );
    let temperature = schema
        .get("properties")
        .and_then(|properties| properties.get("temperatureCelsius"))
        .expect("temperatureCelsius property");
    assert_eq!(
        temperature.get("type").and_then(JsonValue::as_str),
        Some("number")
    );
    let description = temperature
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("temperatureCelsius description");
    assert!(description.contains("Celsius"), "{description}");
    assert!(description.contains("kelvin"), "{description}");
    assert!(description.contains("measure"), "{description}");
    let _ = std::fs::remove_dir_all(root);
}
