//! MCP `experiment.yield`: deterministic Monte Carlo yield estimate over a
//! stored divider against an inclusive measured-voltage spec, the Wilson
//! 95% interval (pinned degenerate ends), failed measures counted against
//! the total draws, strict spec/variation validation, and the documented
//! error codes (`-32602` invalid arguments, `-32001` unknown schematic,
//! `-32003` no active project).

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
        "icstudio-mcp-experiment-yield-{}-{}",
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
        "yield-divider-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

/// Direct Wilson 95% mirror used to check `experiment.yield` output
/// independently of the production helper (same formula as the library's
/// `yield_estimate`: `z = 1.959963984540054`, clamped to `[0, 1]`,
/// degenerate ends pinned).
fn direct_wilson(passing: usize, samples: usize) -> (f64, f64) {
    let n = samples as f64;
    let p = passing as f64 / n;
    let z: f64 = 1.959_963_984_540_054;
    let z_squared = z * z;
    let denominator = 1.0 + z_squared / n;
    let center = (p + z_squared / (2.0 * n)) / denominator;
    let half = z / denominator * (p * (1.0 - p) / n + z_squared / (4.0 * n * n)).sqrt();
    let lower = if passing == 0 {
        0.0
    } else {
        (center - half).max(0.0)
    };
    let upper = if passing == samples {
        1.0
    } else {
        (center + half).min(1.0)
    };
    (lower, upper)
}

fn confidence_interval(body: &JsonValue) -> (f64, f64) {
    let interval = body
        .get("confidenceInterval95")
        .and_then(|value| value.as_array())
        .expect("confidence interval array");
    assert_eq!(interval.len(), 2);
    (
        interval[0].as_f64().expect("CI low"),
        interval[1].as_f64().expect("CI high"),
    )
}

#[test]
fn yield_partial_spec_matches_analytic_divider_and_library() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // rval uniform(1000,3000) against the fixed 1k r2val: the analytic
    // output 1000/(rval+1000) lies in [0.25, 0.5]. The spec 0.3:0.45 cuts
    // that range, so only some draws pass.
    let (spec_low, spec_high): (f64, f64) = (0.3, 0.45);
    let arguments = r#"{"schematic":"divider","measure":"out","seed":42,"samples":16,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.3,"high":0.45}}"#;
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.yield", arguments),
            tool_call(2, "experiment.yield", arguments),
        ],
    );
    // Determinism: the same seed twice produces identical structured JSON.
    assert_eq!(structured(&responses[0]), structured(&responses[1]));

    // Independent expectation from direct Monte Carlo draws plus the
    // analytic divider formula.
    let direct = icstudio_experiment::MonteCarlo {
        seed: 42,
        samples: 16,
        variations: vec![icstudio_experiment::Variation {
            parameter: "rval".to_string(),
            distribution: icstudio_experiment::Distribution::Uniform {
                low: 1000.0,
                high: 3000.0,
            },
        }],
    };
    let analytic_values: Vec<f64> = direct
        .samples()
        .iter()
        .map(|draw| 1000.0 / (draw["rval"] + 1000.0))
        .collect();
    let expected_passing = analytic_values
        .iter()
        .filter(|&value| (spec_low..=spec_high).contains(value))
        .count();
    assert!(
        expected_passing > 0 && expected_passing < 16,
        "spec {spec_low}:{spec_high} must partially pass, got {expected_passing}/16 \
         from analytic values {analytic_values:?}"
    );
    // Cross-check: the library's yield_estimate on the analytic (draw)
    // predicate agrees with the direct count and, through the direct
    // Wilson mirror below, with the tool's measured outcomes.
    let library = icstudio_experiment::yield_estimate(
        |draw| {
            let out = 1000.0 / (draw["rval"] + 1000.0);
            (spec_low..=spec_high).contains(&out)
        },
        &direct,
    );
    assert_eq!(library.samples, 16);
    assert_eq!(library.passing, expected_passing);
    let expected_ci = direct_wilson(expected_passing, 16);
    assert!(
        (expected_ci.0 - library.confidence_interval_95.0).abs() <= 1e-12,
        "direct Wilson low {} vs library {}",
        expected_ci.0,
        library.confidence_interval_95.0
    );
    assert!(
        (expected_ci.1 - library.confidence_interval_95.1).abs() <= 1e-12,
        "direct Wilson high {} vs library {}",
        expected_ci.1,
        library.confidence_interval_95.1
    );

    let body = structured(&responses[0]);
    assert_eq!(
        body.get("schematic").and_then(JsonValue::as_str),
        Some("divider")
    );
    assert_eq!(body.get("measure").and_then(JsonValue::as_str), Some("out"));
    let spec = body.get("spec").expect("spec object");
    assert_eq!(spec.get("low").and_then(JsonValue::as_f64), Some(spec_low));
    assert_eq!(
        spec.get("high").and_then(JsonValue::as_f64),
        Some(spec_high)
    );
    assert_eq!(body.get("seed").and_then(JsonValue::as_i64), Some(42));
    assert_eq!(body.get("samples").and_then(JsonValue::as_i64), Some(16));
    assert_eq!(
        body.get("passing").and_then(JsonValue::as_i64),
        Some(expected_passing as i64)
    );
    assert_eq!(
        body.get("failedMeasures").and_then(JsonValue::as_i64),
        Some(0)
    );
    let expected_yield = expected_passing as f64 / 16.0;
    let yielded = body
        .get("yield")
        .and_then(JsonValue::as_f64)
        .expect("yield");
    assert!(
        (yielded - expected_yield).abs() <= 1e-12,
        "yield {yielded} vs expected {expected_yield}"
    );
    assert!(
        (yielded - library.yield_fraction).abs() <= 1e-12,
        "yield {yielded} vs library {}",
        library.yield_fraction
    );
    let (low, high) = confidence_interval(body);
    assert!(
        (low - expected_ci.0).abs() <= 1e-12,
        "CI low {low} vs expected {}",
        expected_ci.0
    );
    assert!(
        (high - expected_ci.1).abs() <= 1e-12,
        "CI high {high} vs expected {}",
        expected_ci.1
    );
    assert!(
        (low - library.confidence_interval_95.0).abs() <= 1e-12,
        "CI low {low} vs library {}",
        library.confidence_interval_95.0
    );
    assert!(
        (high - library.confidence_interval_95.1).abs() <= 1e-12,
        "CI high {high} vs library {}",
        library.confidence_interval_95.1
    );

    // Nothing was persisted, and the stored schematic is untouched.
    assert!(!root.join(".icstudio/results").exists());
    let stored = SchematicStore::open(&root, "divider").unwrap();
    assert_eq!(stored.revision(), 1);
    assert_eq!(
        stored.parameters().get("rval").map(String::as_str),
        Some("1k")
    );
    assert_eq!(
        stored.parameters().get("r2val").map(String::as_str),
        Some("1k")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_none_and_all_pass_pin_the_interval_ends() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // No pass: the analytic output never exceeds 0.5, so a spec above
    // that range passes nothing. The Wilson lower bound is pinned to
    // exactly 0.0, as in the library.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.6,"high":0.7}}"#,
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(body.get("passing").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(
        body.get("failedMeasures").and_then(JsonValue::as_i64),
        Some(0)
    );
    assert_eq!(body.get("samples").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(body.get("yield").and_then(JsonValue::as_f64), Some(0.0));
    let (low, upper) = confidence_interval(body);
    assert_eq!(low, 0.0);
    let expected_upper = direct_wilson(0, 4).1;
    assert!(
        (upper - expected_upper).abs() <= 1e-12,
        "CI high {upper} vs expected {expected_upper}"
    );
    assert!(upper < 1.0, "CI high {upper}");

    // Every pass: the spec 0.25:0.5 is the whole analytic range
    // [1000/4000, 1000/2000], so every draw passes. The Wilson upper
    // bound is pinned to exactly 1.0, as in the library.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}}"#,
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(body.get("passing").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(
        body.get("failedMeasures").and_then(JsonValue::as_i64),
        Some(0)
    );
    assert_eq!(body.get("yield").and_then(JsonValue::as_f64), Some(1.0));
    let (lower, high) = confidence_interval(body);
    assert_eq!(high, 1.0);
    let expected_lower = direct_wilson(4, 4).0;
    assert!(
        (lower - expected_lower).abs() <= 1e-12,
        "CI low {lower} vs expected {expected_lower}"
    );
    assert!(lower > 0.0, "CI low {lower}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_unknown_measure_node_counts_every_measure_as_failed() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"missing-node","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5}}"#,
        )],
    );
    // Documented choice (see `experiment_yield_tool`): failed measures
    // count as not passing, are tallied in `failedMeasures`, and keep the
    // total draw count as the denominator. The tool still succeeds with
    // structured results.
    let body = structured(&responses[0]);
    assert_eq!(body.get("passing").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(
        body.get("failedMeasures").and_then(JsonValue::as_i64),
        Some(4)
    );
    assert_eq!(body.get("samples").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(body.get("yield").and_then(JsonValue::as_f64), Some(0.0));
    let (low, upper) = confidence_interval(body);
    assert_eq!(low, 0.0);
    let expected_upper = direct_wilson(0, 4).1;
    assert!(
        (upper - expected_upper).abs() <= 1e-12,
        "CI high {upper} vs expected {expected_upper}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_equal_spec_bounds_are_allowed() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // low == high is an exact-value pass (see the tool docs), not a
    // validation error: the call succeeds and echoes the equal bounds.
    // (Whether a simulated voltage equals the bound exactly is the
    // caller's spec choice; only the structured shape is asserted here.)
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.5,"high":0.5}}"#,
        )],
    );
    let body = structured(&responses[0]);
    let spec = body.get("spec").expect("spec object");
    assert_eq!(spec.get("low").and_then(JsonValue::as_f64), Some(0.5));
    assert_eq!(spec.get("high").and_then(JsonValue::as_f64), Some(0.5));
    assert_eq!(body.get("samples").and_then(JsonValue::as_i64), Some(2));
    assert_eq!(
        body.get("failedMeasures").and_then(JsonValue::as_i64),
        Some(0)
    );
    let passing = body
        .get("passing")
        .and_then(JsonValue::as_i64)
        .expect("passing");
    assert!((0..=2).contains(&passing), "passing {passing}");
    let yielded = body
        .get("yield")
        .and_then(JsonValue::as_f64)
        .expect("yield");
    assert!(
        (yielded - passing as f64 / 2.0).abs() <= 1e-12,
        "yield {yielded} vs passing/2"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_accepts_the_full_unsigned_seed_range() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // The seed is parsed from the raw JSON number as a u64 (as in
    // `experiment.montecarlo`), so values above i64::MAX are honoured.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"out","seed":18446744073709551615,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.2,"high":0.6}}"#,
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("seed"),
        Some(&JsonValue::Number("18446744073709551615".to_string()))
    );
    assert_eq!(body.get("samples").and_then(JsonValue::as_i64), Some(2));
    assert_eq!(
        body.get("failedMeasures").and_then(JsonValue::as_i64),
        Some(0)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_rejects_bad_spec_shapes() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let variations = r#"[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]"#;
    let arguments = [
        // low > high.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations},\"spec\":{{\"low\":0.5,\"high\":0.25}}}}"
        ),
        // Missing spec entirely.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations}}}"
        ),
        // Missing bounds.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations},\"spec\":{{\"high\":0.5}}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations},\"spec\":{{\"low\":0.1}}}}"
        ),
        // Non-finite bounds (1e999 overflows f64).
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations},\"spec\":{{\"low\":1e999,\"high\":0.5}}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations},\"spec\":{{\"low\":0.1,\"high\":1e999}}}}"
        ),
        // Non-number bound.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations},\"spec\":{{\"low\":\"0.3\",\"high\":0.45}}}}"
        ),
        // Spec is not an object (string grammar and array shapes).
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations},\"spec\":\"0.3:0.45\"}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations},\"spec\":[0.3,0.45]}}"
        ),
        // Unknown field inside the spec object.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":{variations},\"spec\":{{\"low\":0.3,\"high\":0.45,\"extra\":1}}}}"
        ),
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "experiment.yield", arguments))
        .collect();
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), requests.len());
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    // The named errors carry the offending shape.
    let reversed = error_message(&responses[0]);
    assert!(reversed.contains("low <= high"), "{reversed}");
    assert!(reversed.contains("low > high"), "{reversed}");
    let missing_spec = error_message(&responses[1]);
    assert!(missing_spec.contains("spec"), "{missing_spec}");
    for index in [4, 5] {
        let message = error_message(&responses[index]);
        assert!(message.contains("finite"), "{message}");
    }
    let unknown_field = error_message(&responses[9]);
    assert!(unknown_field.contains("extra"), "{unknown_field}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_rejects_an_undeclared_parameter_naming_the_declared_ones() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"nope","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.3,"high":0.45}}"#,
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    let message = error_message(&responses[0]);
    assert!(message.contains("experiment.yield"), "{message}");
    assert!(message.contains("nope"), "{message}");
    assert!(message.contains("divider"), "{message}");
    assert!(message.contains("declared parameters"), "{message}");
    assert!(message.contains("rval"), "{message}");
    assert!(message.contains("r2val"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_rejects_bad_variation_shapes() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let spec = r#""spec":{"low":0.3,"high":0.45}"#;
    let arguments = [
        // Unknown flat `kind` discriminator.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{{\"parameter\":\"rval\",\"kind\":\"normal\",\"mean\":1000,\"stddev\":100}}],{spec}}}"
        ),
        // Both distributions.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":100}},\"uniform\":{{\"low\":1000,\"high\":3000}}}}],{spec}}}"
        ),
        // Neither distribution.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{{\"parameter\":\"rval\"}}],{spec}}}"
        ),
        // Missing distribution number.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000}}}}],{spec}}}"
        ),
        // Non-finite distribution number (1e999 overflows f64).
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{{\"parameter\":\"rval\",\"uniform\":{{\"low\":1e999,\"high\":3000}}}}],{spec}}}"
        ),
        // Duplicate parameter.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{{\"parameter\":\"rval\",\"uniform\":{{\"low\":1000,\"high\":3000}}}},{{\"parameter\":\"rval\",\"normal\":{{\"mean\":1000,\"stddev\":100}}}}],{spec}}}"
        ),
        // Empty parameter name.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{{\"parameter\":\"\",\"uniform\":{{\"low\":1000,\"high\":3000}}}}],{spec}}}"
        ),
        // Non-object variation entry.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[42],{spec}}}"
        ),
        // Empty `variations` array.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[],{spec}}}"
        ),
        // Missing `variations`.
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,{spec}}}"
        ),
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(20 + index as u64, "experiment.yield", arguments))
        .collect();
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), requests.len());
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    assert!(
        error_message(&responses[0]).contains("kind"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[1]).contains("exactly one"),
        "{}",
        error_message(&responses[1])
    );
    assert!(
        error_message(&responses[4]).contains("finite"),
        "{}",
        error_message(&responses[4])
    );
    let duplicate = error_message(&responses[5]);
    assert!(duplicate.contains("duplicate"), "{duplicate}");
    assert!(duplicate.contains("rval"), "{duplicate}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_rejects_bad_seed_and_samples() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let variations = r#"[{"parameter":"rval","uniform":{"low":1000,"high":3000}}]"#;
    let spec = r#""spec":{"low":0.3,"high":0.45}"#;
    let arguments = [
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":0,\"variations\":{variations},{spec}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":257,\"variations\":{variations},{spec}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":-1,\"samples\":2,\"variations\":{variations},{spec}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":1.5,\"samples\":2,\"variations\":{variations},{spec}}}"
        ),
        format!(
            "{{\"schematic\":\"divider\",\"measure\":\"out\",\"samples\":2,\"variations\":{variations},{spec}}}"
        ),
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(40 + index as u64, "experiment.yield", arguments))
        .collect();
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), requests.len());
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    for index in [0, 1] {
        let message = error_message(&responses[index]);
        assert!(message.contains("samples"), "{message}");
        assert!(message.contains("256"), "{message}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_unknown_schematic_is_a_named_runtime_error() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.yield",
            r#"{"schematic":"missing","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.3,"high":0.45}}"#,
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("unknown schematic 'missing'"), "{message}");
    assert!(message.contains("divider"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_requires_an_active_project_after_argument_validation() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.3,"high":0.45}}"#,
            ),
            // Invalid arguments are reported before the missing project,
            // matching the precedence of `experiment.corners` and
            // `experiment.montecarlo`.
            tool_call(
                2,
                "experiment.yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":0,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.3,"high":0.45}}"#,
            ),
            tool_call(
                3,
                "experiment.yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.45,"high":0.3}}"#,
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32602);
    assert_eq!(error_code(&responses[2]), -32602);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_tool_list_entry_mirrors_the_corners_annotations() {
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
    let yield_tool = find("experiment.yield");
    let corners = find("experiment.corners");
    let simulate = find("simulate");
    // The annotations mirror `experiment.corners` exactly, but not
    // `simulate`: a completed run appends one history line, so the
    // experiment run tools are not read-only.
    assert_eq!(yield_tool.get("annotations"), corners.get("annotations"));
    assert_eq!(
        simulate.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    let annotations = yield_tool.get("annotations").expect("annotations");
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

    // The description documents the variation shape and the spec semantics.
    let description = yield_tool
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    assert!(description.contains("uniform:{low,high}"), "{description}");
    assert!(
        description.contains("normal:{mean,stddev}"),
        "{description}"
    );
    assert!(description.contains("failedMeasures"), "{description}");
    assert!(
        description.contains("confidenceInterval95"),
        "{description}"
    );

    // The schema requires all six arguments, bounds `samples` to the
    // same 256 cap the handler enforces, and describes the variation
    // objects and the spec object.
    let schema = yield_tool.get("inputSchema").expect("inputSchema");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        required,
        [
            "schematic",
            "measure",
            "seed",
            "samples",
            "variations",
            "spec"
        ]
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
    assert_eq!(seed.get("minimum").and_then(JsonValue::as_i64), Some(0));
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

    let spec = properties.get("spec").expect("spec property");
    assert_eq!(spec.get("type").and_then(JsonValue::as_str), Some("object"));
    assert_eq!(
        spec.get("additionalProperties"),
        Some(&JsonValue::Bool(false))
    );
    let spec_required: Vec<String> = spec
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("spec required array")
        .iter()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect();
    assert_eq!(spec_required, ["low", "high"]);
    let spec_properties = spec.get("properties").expect("spec properties");
    for bound in ["low", "high"] {
        assert_eq!(
            spec_properties
                .get(bound)
                .and_then(|property| property.get("type"))
                .and_then(JsonValue::as_str),
            Some("number"),
            "spec bound '{bound}'"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_persist_stores_each_successful_sample_and_reports_persisted_runs() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // 4 draws of rval uniform(1000,3000) against the fixed 1k r2val:
    // every analytic output 1000/(rval+1000) lies in [0.25, 0.5], so
    // every measure succeeds (and passes the 0.25:0.5 spec).
    let raw = serve_raw(
        &server,
        &[tool_call(
            1,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":true}"#,
        )],
    );
    // `persistedRuns` sits immediately after `confidenceInterval95`,
    // the last legacy key (the corners/montecarlo placement analogue).
    let ci_at = raw
        .find("\"confidenceInterval95\":")
        .expect("confidenceInterval95 key");
    let runs_at = raw.find("\"persistedRuns\":").expect("persistedRuns key");
    assert!(ci_at < runs_at, "persistedRuns placement: {raw}");
    assert!(
        raw[ci_at..].contains("],\"persistedRuns\":["),
        "persistedRuns follows the confidence interval array: {raw}"
    );
    let response = parse(raw.lines().next().expect("one response line")).unwrap();
    let body = structured(&response);
    assert_eq!(body.get("samples").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(body.get("passing").and_then(JsonValue::as_i64), Some(4));
    assert_eq!(
        body.get("failedMeasures").and_then(JsonValue::as_i64),
        Some(0)
    );

    let persisted = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted.len(), 4);
    let run_ids: Vec<String> = persisted
        .iter()
        .map(|run| run.as_str().expect("persisted run id").to_string())
        .collect();
    // Four distinct draws store four distinct runs.
    let mut distinct = run_ids.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 4, "run ids: {run_ids:?}");

    // Every persisted run is an ordinary result-store run whose `out`
    // equals its draw's analytic divider output, in draw order.
    let direct = icstudio_experiment::MonteCarlo {
        seed: 42,
        samples: 4,
        variations: vec![icstudio_experiment::Variation {
            parameter: "rval".to_string(),
            distribution: icstudio_experiment::Distribution::Uniform {
                low: 1000.0,
                high: 3000.0,
            },
        }],
    };
    for (run_id, draw) in run_ids.iter().zip(direct.samples()) {
        let expected_value = 1000.0 / (draw["rval"] + 1000.0);
        let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
            .expect("persisted yield run opens");
        assert_eq!(stored.manifest().run_id, *run_id);
        assert_eq!(stored.manifest().analysis, "op");
        let signal = stored.signals().get("out").expect("out signal");
        assert_eq!(signal.values.len(), 1);
        assert!(
            (signal.values[0] - expected_value).abs() < 1e-6,
            "run {run_id} out {} vs analytic {expected_value}",
            signal.values[0]
        );
    }
    let mut listed = ResultStore::list(&root.join(".icstudio/results")).unwrap();
    listed.sort();
    assert_eq!(listed, distinct);

    // The stored schematic itself is untouched by the persisted runs.
    let stored_schematic = SchematicStore::open(&root, "divider").unwrap();
    assert_eq!(stored_schematic.revision(), 1);
    assert_eq!(
        stored_schematic
            .parameters()
            .get("rval")
            .map(String::as_str),
        Some("1k")
    );

    // An explicit `persist:false` afterwards reports no `persistedRuns`
    // key and stores nothing new (the legacy byte-identical shape).
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":false}"#,
        )],
    );
    let body = structured(&responses[0]);
    assert!(body.get("persistedRuns").is_none(), "{body:?}");
    assert_eq!(body.get("passing").and_then(JsonValue::as_i64), Some(4));
    let mut listed_after = ResultStore::list(&root.join(".icstudio/results")).unwrap();
    listed_after.sort();
    assert_eq!(listed_after, distinct);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_persist_with_unknown_measure_node_returns_all_nulls_and_stores_nothing() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"missing-node","seed":42,"samples":4,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":true}"#,
        )],
    );
    // Structured partial results, as without persist: the tool
    // succeeds, every measure fails on the unknown node, and no run
    // is stored for a failed measure.
    let body = structured(&responses[0]);
    assert_eq!(body.get("passing").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(
        body.get("failedMeasures").and_then(JsonValue::as_i64),
        Some(4)
    );
    let persisted = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted.len(), 4);
    assert!(
        persisted.iter().all(|run| *run == JsonValue::Null),
        "persistedRuns: {persisted:?}"
    );
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_persist_wrong_type_is_invalid_before_the_active_project_check() {
    let root = parameterized_divider_project();
    // Wrong-typed `persist` is a `-32602` even with no active project,
    // matching the precedence of `experiment.corners` and `simulate`.
    let unconfigured = McpServer::new(root.clone(), None);
    let responses = serve(
        &unconfigured,
        &[tool_call(
            1,
            "experiment.yield",
            r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.3,"high":0.45},"persist":"yes"}"#,
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);

    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                2,
                "experiment.yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.3,"high":0.45},"persist":1}"#,
            ),
            tool_call(
                3,
                "experiment.yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":2,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.3,"high":0.45},"persist":null}"#,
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
fn yield_tool_list_persist_schema_is_an_optional_boolean() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[r#"{"jsonrpc":"2.0","id":8,"method":"tools/list","params":{}}"#.to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let yield_tool = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("experiment.yield"))
        .expect("experiment.yield tool");
    let schema = yield_tool.get("inputSchema").expect("inputSchema");
    // `persist` is optional: the required list is unchanged.
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        required,
        [
            "schematic",
            "measure",
            "seed",
            "samples",
            "variations",
            "spec"
        ]
    );
    let persist = schema
        .get("properties")
        .and_then(|properties| properties.get("persist"))
        .expect("persist property");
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
    let description = yield_tool
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    assert!(description.contains("persistedRuns"), "{description}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_temperature_celsius_values_invariant_but_persisted_runs_differ() {
    // Honest bound: this tool pins open_demo_level1 (no temperature
    // dependence), so measured outcomes are invariant; only persisted
    // run identity (and the history descriptor, tested in the history
    // file) changes when `temperatureCelsius` is present.
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":true}"#,
            ),
            tool_call(
                2,
                "experiment.yield",
                r#"{"schematic":"divider","measure":"out","seed":42,"samples":3,"variations":[{"parameter":"rval","uniform":{"low":1000,"high":3000}}],"spec":{"low":0.25,"high":0.5},"persist":true,"temperatureCelsius":125}"#,
            ),
        ],
    );
    let absent = structured(&responses[0]).clone();
    let hot = structured(&responses[1]).clone();
    for body in [&absent, &hot] {
        assert!(body.get("temperatureCelsius").is_none(), "{body:?}");
        assert_eq!(
            body.get("failedMeasures").and_then(JsonValue::as_i64),
            Some(0)
        );
    }
    for field in [
        "passing",
        "samples",
        "yield",
        "confidenceInterval95",
        "failedMeasures",
    ] {
        assert_eq!(hot.get(field), absent.get(field), "field {field}");
    }
    assert_ne!(
        hot.get("persistedRuns"),
        absent.get("persistedRuns"),
        "a present temperatureCelsius must fold into the persisted run identity"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn yield_temperature_celsius_rejects_bad_values_before_the_active_project_check() {
    let root = parameterized_divider_project();
    let unconfigured = McpServer::new(root.clone(), None);
    let bad_temperatures = ["-300", "-273.15", "\"hot\"", "1e999", "null"];
    let mut requests: Vec<String> = bad_temperatures
        .iter()
        .enumerate()
        .map(|(index, temperature)| {
            tool_call(
                10 + index as u64,
                "experiment.yield",
                &format!(
                    "{{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                     \"variations\":[{{\"parameter\":\"rval\",\"uniform\":{{\"low\":1000,\"high\":3000}}}}],\
                     \"spec\":{{\"low\":0.25,\"high\":0.5}},\"temperatureCelsius\":{temperature}}}"
                ),
            )
        })
        .collect();
    requests.push(tool_call(
        99,
        "experiment.yield",
        "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
         \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
         \"spec\":{\"low\":0.25,\"high\":0.5},\"temperatureCelsius\":125}",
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
fn yield_tool_list_entry_advertises_temperature_celsius() {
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
    let yield_tool = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("experiment.yield"))
        .expect("experiment.yield tool");
    let schema = yield_tool.get("inputSchema").expect("inputSchema");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        required,
        [
            "schematic",
            "measure",
            "seed",
            "samples",
            "variations",
            "spec"
        ]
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
