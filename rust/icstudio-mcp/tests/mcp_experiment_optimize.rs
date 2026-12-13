//! MCP `experiment.optimize`: normalized-coordinate minimization of the
//! squared operating-point error over a stored divider, the
//! structured-partial failure outcome, strict parameter validation, and
//! the documented error codes (`-32602` invalid arguments, `-32001`
//! unknown schematic, `-32003` no active project).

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
        "icstudio-mcp-experiment-optimize-{}-{}",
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
/// schematic parameters `rval`/`r2val` (both `1k`): optimizing `rval` in
/// absolute ohms against the fixed 1k `r2val` moves the output through
/// `1000 / (rval + 1000)` of the 1 V input.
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
        "optimize-divider-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

#[test]
fn optimize_reduces_the_divider_objective_toward_the_target() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.optimize",
            r#"{"schematic":"divider","measure":"out","target":0.3333333333333333,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}]}"#,
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("schematic").and_then(JsonValue::as_str),
        Some("divider")
    );
    assert_eq!(body.get("measure").and_then(JsonValue::as_str), Some("out"));
    let target = body
        .get("target")
        .and_then(JsonValue::as_f64)
        .expect("target");
    assert!((target - 1.0 / 3.0).abs() < 1e-12, "target {target}");

    // One parameter, `rval` in absolute ohms starting at 1000 against the
    // fixed 1k `r2val`: the start output is 0.5 and the target 1/3 is met
    // at rval=2000. The tool minimizes over normalized unit-box
    // coordinates (see the tool docs), so this run converges for real.
    // Measured on this fixture through the MCP tool (deterministic):
    // best rval 1999.9997824785112 (within 0.00022 ohms of 2000),
    // objective 5.734508514016131e-16, 85 iterations. The assertions
    // below use those measured values with comfortable margin
    // (0.01-ohm tolerance on the best value, objective <= 1e-9,
    // iterations < 500), rather than exact equality.
    let best = body
        .get("parameters")
        .and_then(|parameters| parameters.get("rval"))
        .and_then(JsonValue::as_f64)
        .expect("best rval");
    assert!(
        (best - 2000.0).abs() < 0.01,
        "best rval {best} vs the 2000 optimum"
    );
    let objective = body
        .get("objective")
        .and_then(JsonValue::as_f64)
        .expect("objective");
    assert!((0.0..=1e-9).contains(&objective), "objective {objective}");
    let iterations = body
        .get("iterations")
        .and_then(JsonValue::as_i64)
        .expect("iterations");
    assert!(
        iterations > 0 && iterations < 500,
        "iterations {iterations}"
    );
    assert_eq!(
        body.get("converged"),
        Some(&JsonValue::Bool(true)),
        "{body:?}"
    );

    let history = body
        .get("history")
        .and_then(JsonValue::as_array)
        .expect("history array");
    let history_length = body
        .get("historyLength")
        .and_then(JsonValue::as_i64)
        .expect("historyLength");
    assert_eq!(
        history_length,
        iterations + 1,
        "historyLength {history_length}"
    );
    assert_eq!(
        history.len() as i64,
        history_length.min(64),
        "shown history {} vs historyLength {history_length}",
        history.len()
    );
    let history_values: Vec<f64> = history
        .iter()
        .map(|value| value.as_f64().expect("history entry"))
        .collect();
    let initial_objective = (0.5f64 - 1.0 / 3.0).powi(2);
    assert!(
        (history_values[0] - initial_objective).abs() < 1e-9,
        "history[0] {} vs initial objective {initial_objective}",
        history_values[0]
    );
    assert!(
        history_values.windows(2).all(|pair| pair[1] <= pair[0]),
        "history is not non-increasing: {history_values:?}"
    );
    assert!(
        objective <= history_values.last().copied().unwrap(),
        "objective {objective} vs last shown history value {}",
        history_values.last().copied().unwrap()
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
fn optimize_converges_immediately_when_the_start_is_already_optimal() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.optimize",
            r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":2000,"start":1000},{"name":"r2val","low":500,"high":2000,"start":1000}]}"#,
        )],
    );
    let body = structured(&responses[0]);
    // Both resistors start at 1k, so the output is already the target
    // 0.5: the projected gradient is ~0 and the run converges at the
    // start with a zero objective.
    assert_eq!(
        body.get("converged"),
        Some(&JsonValue::Bool(true)),
        "{body:?}"
    );
    let objective = body
        .get("objective")
        .and_then(JsonValue::as_f64)
        .expect("objective");
    assert!(objective.abs() < 1e-12, "objective {objective}");
    assert_eq!(body.get("iterations").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(
        body.get("historyLength").and_then(JsonValue::as_i64),
        Some(1)
    );
    let history = body
        .get("history")
        .and_then(JsonValue::as_array)
        .expect("history array");
    assert_eq!(history.len(), 1);
    let parameters = body.get("parameters").expect("parameters object");
    for name in ["rval", "r2val"] {
        let best = parameters
            .get(name)
            .and_then(JsonValue::as_f64)
            .expect("best parameter");
        assert!((best - 1000.0).abs() < 1e-9, "{name} {best}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_defaults_the_start_to_the_bounds_midpoint() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "experiment.optimize",
            r#"{"schematic":"divider","measure":"out","target":0.36363636363636365,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        )],
    );
    let body = structured(&responses[0]);
    // No `start`: it defaults to the midpoint of 500:3000, i.e. 1750
    // ohms, where the divider output is 1000/(1750+1000) = 4/11.
    // Targeting exactly that voltage makes the default start optimal,
    // so the run converges at iteration 0 with the midpoint reported.
    assert_eq!(
        body.get("converged"),
        Some(&JsonValue::Bool(true)),
        "{body:?}"
    );
    assert_eq!(body.get("iterations").and_then(JsonValue::as_i64), Some(0));
    let best = body
        .get("parameters")
        .and_then(|parameters| parameters.get("rval"))
        .and_then(JsonValue::as_f64)
        .expect("best rval");
    assert!((best - 1750.0).abs() < 1e-9, "best rval {best}");
    let objective = body
        .get("objective")
        .and_then(JsonValue::as_f64)
        .expect("objective");
    assert!(objective.abs() < 1e-12, "objective {objective}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_unknown_measure_node_succeeds_with_a_null_objective() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "experiment.optimize",
            r#"{"schematic":"divider","measure":"missing-node","target":0.3333333333333333,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}]}"#,
        )],
    );
    // Structured partial results are the contract (the CLI exits 0 too):
    // the first objective evaluation errors on the unknown node, so the
    // library run fails with a NaN objective, no history, and the
    // clamped start as the best parameters; the tool still succeeds
    // with objective null and converged false.
    let body = structured(&responses[0]);
    assert_eq!(body.get("objective"), Some(&JsonValue::Null));
    assert_eq!(body.get("converged"), Some(&JsonValue::Bool(false)));
    assert_eq!(body.get("iterations").and_then(JsonValue::as_i64), Some(0));
    assert_eq!(
        body.get("historyLength").and_then(JsonValue::as_i64),
        Some(0)
    );
    let history = body
        .get("history")
        .and_then(JsonValue::as_array)
        .expect("history array");
    assert!(history.is_empty(), "{body:?}");
    let best = body
        .get("parameters")
        .and_then(|parameters| parameters.get("rval"))
        .and_then(JsonValue::as_f64)
        .expect("best rval");
    assert!((best - 1000.0).abs() < 1e-9, "best rval {best}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_rejects_an_undeclared_parameter_naming_the_declared_ones() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            5,
            "experiment.optimize",
            r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000},{"name":"nope","low":1,"high":2}]}"#,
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
fn optimize_rejects_bad_parameter_specs_and_bad_numbers() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = [
        // Unknown field in a parameter object.
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"extra":1}]}"#,
        // Missing low / high / name.
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"low":500,"high":3000}]}"#,
        // Empty parameter name.
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"","low":500,"high":3000}]}"#,
        // Non-number and non-finite bounds/start (1e999 overflows f64).
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":"500","high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":1e999,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":1e999}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"start":"1000"}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"start":1e999}]}"#,
        // Reversed and degenerate bounds.
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":3000,"high":500}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":500}]}"#,
        // Duplicate parameter.
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000},{"name":"rval","low":600,"high":3000}]}"#,
        // Empty, missing, wrong-typed, and non-object `parameters`.
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":"rval=500:3000"}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[42]}"#,
        // Bad target: missing, wrong-typed, non-finite.
        r#"{"schematic":"divider","measure":"out","parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":"0.5","parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":1e999,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        // Bad maxIterations: zero, negative, non-integer, wrong-typed.
        r#"{"schematic":"divider","measure":"out","target":0.5,"maxIterations":0,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"maxIterations":-1,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"maxIterations":1.5,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"maxIterations":"10","parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        // Bad tolerance: zero, negative, non-finite, wrong-typed.
        r#"{"schematic":"divider","measure":"out","target":0.5,"tolerance":0,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"tolerance":-1,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"tolerance":1e999,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"out","target":0.5,"tolerance":"1e-8","parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        // Empty strings for the other required fields.
        r#"{"schematic":"","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        r#"{"schematic":"divider","measure":"","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
    ];
    let requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "experiment.optimize", arguments))
        .collect();
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), requests.len());
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    let messages: Vec<&str> = responses.iter().map(error_message).collect();
    // The named errors carry the offending shape.
    assert!(
        messages.iter().any(|message| message.contains("extra")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("bounds for 'rval' must satisfy low < high")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("duplicate parameter 'rval'")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|message| message.contains("finite")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|message| message.contains("target")),
        "{messages:?}"
    );
    assert!(
        messages
            .iter()
            .any(|message| message.contains("maxIterations")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|message| message.contains("tolerance")),
        "{messages:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_unknown_schematic_is_a_named_runtime_error() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            6,
            "experiment.optimize",
            r#"{"schematic":"missing","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000}]}"#,
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("unknown schematic 'missing'"), "{message}");
    assert!(message.contains("available:"), "{message}");
    assert!(message.contains("divider"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_requires_an_active_project_after_argument_validation() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[
            tool_call(
                7,
                "experiment.optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}]}"#,
            ),
            // Invalid arguments are reported before the missing project,
            // matching the precedence of `experiment.corners`,
            // `experiment.montecarlo`, and `simulate`.
            tool_call(
                8,
                "experiment.optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":3000,"high":500}]}"#,
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32602);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_tool_list_entry_mirrors_the_simulate_annotations() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[r#"{"jsonrpc":"2.0","id":9,"method":"tools/list","params":{}}"#.to_string()],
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
    let optimize = find("experiment.optimize");
    let simulate = find("simulate");
    let corners = find("experiment.corners");
    // The annotations mirror `experiment.corners` exactly, but not
    // `simulate`: a completed run appends one history line, so the
    // experiment run tools are not read-only.
    assert_eq!(
        simulate.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(optimize.get("annotations"), corners.get("annotations"));
    let annotations = optimize.get("annotations").expect("annotations");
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

    // The description documents the normalized coordinates.
    let description = optimize
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    assert!(description.contains("normalized"), "{description}");
    assert!(
        description.contains("tolerance applies in the normalized"),
        "{description}"
    );

    // The schema requires the four core arguments, describes the
    // parameter objects, and bounds the optional tuning arguments.
    let schema = optimize.get("inputSchema").expect("inputSchema");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic", "measure", "target", "parameters"]);
    let properties = schema.get("properties").expect("properties");
    let target = properties.get("target").expect("target property");
    assert_eq!(
        target.get("type").and_then(JsonValue::as_str),
        Some("number")
    );
    let parameters = properties.get("parameters").expect("parameters property");
    assert_eq!(
        parameters.get("type").and_then(JsonValue::as_str),
        Some("array")
    );
    assert_eq!(
        parameters.get("minItems").and_then(JsonValue::as_i64),
        Some(1)
    );
    let items = parameters.get("items").expect("parameter items");
    assert_eq!(
        items.get("type").and_then(JsonValue::as_str),
        Some("object")
    );
    assert_eq!(
        items.get("additionalProperties"),
        Some(&JsonValue::Bool(false))
    );
    let item_required: Vec<String> = items
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("item required array")
        .iter()
        .filter_map(|value| value.as_str().map(str::to_string))
        .collect();
    assert_eq!(item_required, ["name", "low", "high"]);
    let item_properties = items.get("properties").expect("parameter item properties");
    for field in ["name", "low", "high", "start"] {
        assert!(
            item_properties.get(field).is_some(),
            "parameter items missing '{field}'"
        );
    }
    let max_iterations = properties
        .get("maxIterations")
        .expect("maxIterations property");
    assert_eq!(
        max_iterations.get("type").and_then(JsonValue::as_str),
        Some("integer")
    );
    assert_eq!(
        max_iterations.get("minimum").and_then(JsonValue::as_i64),
        Some(1)
    );
    let tolerance = properties.get("tolerance").expect("tolerance property");
    assert_eq!(
        tolerance.get("type").and_then(JsonValue::as_str),
        Some("number")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_persist_true_converges_and_stores_the_best_run() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let raw = serve_raw(
        &server,
        &[tool_call(
            1,
            "experiment.optimize",
            r#"{"schematic":"divider","measure":"out","target":0.3333333333333333,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}],"persist":true}"#,
        )],
    );
    let response = parse(raw.lines().next().expect("one response line")).unwrap();
    let body = structured(&response);
    // The same measured convergence margins as the non-persisted divider
    // test above (best within 0.01 ohm of 2000, objective <= 1e-9):
    // objective evaluations never persist, so minimization is unchanged.
    let best = body
        .get("parameters")
        .and_then(|parameters| parameters.get("rval"))
        .and_then(JsonValue::as_f64)
        .expect("best rval");
    assert!(
        (best - 2000.0).abs() < 0.01,
        "best rval {best} vs the 2000 optimum"
    );
    let objective = body
        .get("objective")
        .and_then(JsonValue::as_f64)
        .expect("objective");
    assert!((0.0..=1e-9).contains(&objective), "objective {objective}");
    assert_eq!(body.get("converged"), Some(&JsonValue::Bool(true)));
    assert!(body.get("persistError").is_none(), "{body:?}");
    let run_id = body
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun id")
        .to_string();
    assert!(!run_id.is_empty());
    // `persistedRun` sits immediately after `historyLength` (the corners
    // analogue: after the last legacy key). JSON consumers do not depend
    // on key order, but this pins our documented placement.
    let history_length = body
        .get("historyLength")
        .and_then(JsonValue::as_i64)
        .expect("historyLength");
    assert!(
        raw.contains(&format!(
            "\"historyLength\":{history_length},\"persistedRun\":\"{run_id}\""
        )),
        "persistedRun placement: {raw}"
    );

    // The persisted run is an ordinary result-store run whose `out`
    // matches the target within the objective's own tolerance:
    // |out - target| equals sqrt(objective) for the best parameters.
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .expect("persisted optimize run opens");
    assert_eq!(stored.manifest().run_id, run_id);
    assert_eq!(stored.manifest().analysis, "op");
    let signal = stored.signals().get("out").expect("out signal");
    assert_eq!(signal.values.len(), 1);
    let target = 1.0 / 3.0;
    assert!(
        (signal.values[0] - target).abs() < 1e-6,
        "persisted out {} vs target {target}",
        signal.values[0]
    );
    assert!(
        ((signal.values[0] - target).abs() - objective.sqrt()).abs() < 1e-6,
        "persisted out {} vs sqrt(objective) {}",
        signal.values[0],
        objective.sqrt()
    );
    let mut listed = ResultStore::list(&root.join(".icstudio/results")).unwrap();
    listed.sort();
    assert_eq!(listed.as_slice(), [run_id.as_str()]);

    // The stored schematic itself is untouched by the persisted run.
    let stored_schematic = SchematicStore::open(&root, "divider").unwrap();
    assert_eq!(stored_schematic.revision(), 1);
    assert_eq!(
        stored_schematic
            .parameters()
            .get("rval")
            .map(String::as_str),
        Some("1k")
    );

    // An explicit `persist:false` afterwards reports no `persistedRun`
    // (and no `persistError`) key and stores nothing new.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.optimize",
            r#"{"schematic":"divider","measure":"out","target":0.3333333333333333,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}],"persist":false}"#,
        )],
    );
    let body = structured(&responses[0]);
    assert!(body.get("persistedRun").is_none(), "{body:?}");
    assert!(body.get("persistError").is_none(), "{body:?}");
    let mut listed_after = ResultStore::list(&root.join(".icstudio/results")).unwrap();
    listed_after.sort();
    assert_eq!(listed_after, [run_id]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_without_persist_reports_no_persisted_keys_and_stores_nothing() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.optimize",
            // Already-optimal start (as in the dedicated test above), so
            // this pins only the output shape: absent `persist`, the
            // legacy keys are unchanged and no result is stored.
            r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":2000,"start":1000}]}"#,
        )],
    );
    let body = structured(&responses[0]);
    assert!(body.get("persistedRun").is_none(), "{body:?}");
    assert!(body.get("persistError").is_none(), "{body:?}");
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_persist_with_unknown_measure_node_reports_null_and_stores_nothing() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.optimize",
            r#"{"schematic":"divider","measure":"missing-node","target":0.3333333333333333,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}],"persist":true}"#,
        )],
    );
    // Structured partial result, as without persist: the objective is
    // null, nothing is stored, and `persistedRun` is present only as
    // null (no re-run was attempted, so no `persistError` either).
    let body = structured(&responses[0]);
    assert_eq!(body.get("objective"), Some(&JsonValue::Null));
    assert_eq!(body.get("converged"), Some(&JsonValue::Bool(false)));
    assert_eq!(body.get("persistedRun"), Some(&JsonValue::Null));
    assert!(body.get("persistError").is_none(), "{body:?}");
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_persist_wrong_type_is_invalid_before_the_active_project_check() {
    let root = parameterized_divider_project();
    // Wrong-typed `persist` is a `-32602` even with no active project,
    // matching the precedence of `experiment.corners` and `simulate`.
    let unconfigured = McpServer::new(root.clone(), None);
    let responses = serve(
        &unconfigured,
        &[tool_call(
            1,
            "experiment.optimize",
            r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}],"persist":"yes"}"#,
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);

    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                2,
                "experiment.optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}],"persist":1}"#,
            ),
            tool_call(
                3,
                "experiment.optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":3000,"start":1000}],"persist":null}"#,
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
fn optimize_tool_list_persist_schema_is_an_optional_boolean() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[r#"{"jsonrpc":"2.0","id":9,"method":"tools/list","params":{}}"#.to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let optimize = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("experiment.optimize"))
        .expect("experiment.optimize tool");
    let schema = optimize.get("inputSchema").expect("inputSchema");
    // `persist` is optional: the required list is unchanged.
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic", "measure", "target", "parameters"]);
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
        persist_description.contains("persistedRun"),
        "{persist_description}"
    );
    assert!(
        persist_description.contains("persistError"),
        "{persist_description}"
    );
    let description = optimize
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    assert!(description.contains("persistedRun"), "{description}");
    assert!(description.contains("persistError"), "{description}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_persist_failure_after_finite_objective_reports_persist_error() {
    let root = parameterized_divider_project();
    // Block the result store with a regular file where the results
    // directory belongs, so the persisted re-run's store write fails
    // after minimization succeeded with a finite objective.
    std::fs::create_dir_all(root.join(".icstudio")).unwrap();
    std::fs::write(root.join(".icstudio/results"), b"blocked").unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let raw = serve_raw(
        &server,
        &[tool_call(
            1,
            "experiment.optimize",
            // Already-optimal start (output 0.5 at rval=1000): the
            // objective is finite (0), so the persisted re-run is
            // attempted and fails in the store.
            r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":2000,"start":1000}],"persist":true}"#,
        )],
    );
    let response = parse(raw.lines().next().expect("one response line")).unwrap();
    let body = structured(&response);
    // The call still succeeds: the objective and best parameters from
    // the successful minimization are reported, with `persistedRun`
    // null and a `persistError` naming the store failure (no run id is
    // invented for a run that was never stored).
    let objective = body
        .get("objective")
        .and_then(JsonValue::as_f64)
        .expect("objective");
    assert!(objective.abs() < 1e-12, "objective {objective}");
    assert_eq!(body.get("converged"), Some(&JsonValue::Bool(true)));
    assert_eq!(body.get("persistedRun"), Some(&JsonValue::Null));
    let persist_error = body
        .get("persistError")
        .and_then(JsonValue::as_str)
        .expect("persistError string");
    assert!(!persist_error.is_empty(), "{body:?}");
    let run_at = raw
        .find("\"persistedRun\":null")
        .expect("persistedRun null");
    let error_at = raw.find("\"persistError\":").expect("persistError key");
    assert!(run_at < error_at, "persistError placement: {raw}");
    assert!(root.join(".icstudio/results").is_file());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_temperature_celsius_values_invariant_but_persisted_run_differ() {
    // Honest bound: this tool pins open_demo_level1 (no temperature
    // dependence), so measured outcomes are invariant; only persisted
    // run identity (and the history descriptor, tested in the history
    // file) changes when `temperatureCelsius` is present. The start is
    // already optimal (output 0.5 at rval=1000), so the run converges
    // at iteration 0 in both cases.
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":2000,"start":1000}],"persist":true}"#,
            ),
            tool_call(
                2,
                "experiment.optimize",
                r#"{"schematic":"divider","measure":"out","target":0.5,"parameters":[{"name":"rval","low":500,"high":2000,"start":1000}],"persist":true,"temperatureCelsius":125}"#,
            ),
        ],
    );
    let absent = structured(&responses[0]).clone();
    let hot = structured(&responses[1]).clone();
    for body in [&absent, &hot] {
        assert!(body.get("temperatureCelsius").is_none(), "{body:?}");
        assert_eq!(body.get("persistError"), None, "{body:?}");
    }
    for field in [
        "parameters",
        "objective",
        "iterations",
        "converged",
        "history",
        "historyLength",
    ] {
        assert_eq!(hot.get(field), absent.get(field), "field {field}");
    }
    let absent_run = absent
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun id");
    let hot_run = hot
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun id");
    assert_ne!(
        hot_run, absent_run,
        "a present temperatureCelsius must fold into the persisted run identity"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn optimize_temperature_celsius_rejects_bad_values_before_the_active_project_check() {
    let root = parameterized_divider_project();
    let unconfigured = McpServer::new(root.clone(), None);
    let bad_temperatures = ["-300", "-273.15", "\"hot\"", "1e999", "null"];
    let mut requests: Vec<String> = bad_temperatures
        .iter()
        .enumerate()
        .map(|(index, temperature)| {
            tool_call(
                10 + index as u64,
                "experiment.optimize",
                &format!(
                    "{{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
                     \"parameters\":[{{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000}}],\
                     \"temperatureCelsius\":{temperature}}}"
                ),
            )
        })
        .collect();
    requests.push(tool_call(
        99,
        "experiment.optimize",
        "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
         \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000}],\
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
fn optimize_tool_list_entry_advertises_temperature_celsius() {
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
    let optimize = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("experiment.optimize"))
        .expect("experiment.optimize tool");
    let schema = optimize.get("inputSchema").expect("inputSchema");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic", "measure", "target", "parameters"]);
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
    assert!(description.contains("objective"), "{description}");
    let _ = std::fs::remove_dir_all(root);
}
