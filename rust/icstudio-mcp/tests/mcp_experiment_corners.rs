//! MCP `experiment.corners`: declared-parameter sweeps over a stored
//! divider, the summary statistics, per-corner failures, and the documented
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
        "icstudio-mcp-experiment-corners-{}-{}",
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
/// schematic parameters `rval`/`r2val` (both `1k`): sweeping `rval` over
/// 1k/2k/3k moves the output through 1/2, 1/3, and 1/4 of the 1 V input.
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
        "corners-divider-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

#[test]
fn corners_sweep_a_declared_parameter_and_summarize() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\",\"2k\",\"3k\"],\"measure\":\"out\"}",
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("schematic").and_then(JsonValue::as_str),
        Some("divider")
    );
    assert_eq!(
        body.get("parameter").and_then(JsonValue::as_str),
        Some("rval")
    );
    assert_eq!(body.get("measure").and_then(JsonValue::as_str), Some("out"));
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
    // Without `persist` the output is the legacy shape: no `persistedRuns`.
    assert!(body.get("persistedRuns").is_none());

    let corners = body
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    assert_eq!(corners.len(), 3);
    let names: Vec<&str> = corners
        .iter()
        .map(|corner| {
            corner
                .get("name")
                .and_then(JsonValue::as_str)
                .expect("corner name")
        })
        .collect();
    assert_eq!(names, ["rval=1k", "rval=2k", "rval=3k"]);
    let values: Vec<f64> = corners
        .iter()
        .map(|corner| {
            assert_eq!(corner.get("error"), Some(&JsonValue::Null));
            corner
                .get("value")
                .and_then(JsonValue::as_f64)
                .expect("corner value")
        })
        .collect();
    for (actual, expected) in values.iter().zip([0.5, 1.0 / 3.0, 0.25]) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "corner value {actual}, expected {expected}"
        );
    }

    // The summary is exactly the direct summary of the corner values.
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
fn corners_unknown_measure_node_fails_every_corner_without_summary() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\",\"2k\",\"3k\"],\"measure\":\"missing-node\"}",
        )],
    );
    // Structured partial results are the contract (the CLI exits 0 too):
    // the tool call succeeds with per-corner errors.
    let body = structured(&responses[0]);
    let corners = body
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    assert_eq!(corners.len(), 3);
    for corner in corners {
        assert_eq!(corner.get("value"), Some(&JsonValue::Null));
        let error = corner
            .get("error")
            .and_then(JsonValue::as_str)
            .expect("corner error");
        assert!(error.contains("missing-node"), "{error}");
        assert!(error.contains("divider"), "{error}");
        assert!(error.contains("available:"), "{error}");
    }
    assert_eq!(body.get("summary"), Some(&JsonValue::Null));
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(3));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_rejects_an_undeclared_parameter_naming_the_declared_ones() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"nope\",\
             \"values\":[\"1k\",\"2k\"],\"measure\":\"out\"}",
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
fn corners_rejects_bad_values_shapes_and_empty_strings() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let many = (0..65).map(|_| "\"1k\"").collect::<Vec<_>>().join(",");
    let arguments = [
        // Empty array.
        "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[],\"measure\":\"out\"}",
        // Empty string entries.
        "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"\"],\"measure\":\"out\"}",
        "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\",\"\"],\"measure\":\"out\"}",
        // Non-string entry.
        "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[1],\"measure\":\"out\"}",
        // Missing and wrong-typed `values`.
        "{\"schematic\":\"divider\",\"param\":\"rval\",\"measure\":\"out\"}",
        "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":\"1k,2k\",\"measure\":\"out\"}",
        // Empty strings for the other required fields.
        "{\"schematic\":\"\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"}",
        "{\"schematic\":\"divider\",\"param\":\"\",\"values\":[\"1k\"],\"measure\":\"out\"}",
        "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"\"}",
    ];
    let mut requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "experiment.corners", arguments))
        .collect();
    let too_many = format!(
        "{{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[{many}],\"measure\":\"out\"}}"
    );
    requests.push(tool_call(99, "experiment.corners", &too_many));

    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), requests.len());
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    // The length and emptiness errors name the bound and the field.
    let last = error_message(&responses[responses.len() - 1]);
    assert!(last.contains("values"), "{last}");
    assert!(last.contains("at most 64 values; got 65"), "{last}");
    assert!(error_message(&responses[0]).contains("values"));
    assert!(error_message(&responses[1]).contains("values"));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_unknown_schematic_is_a_named_runtime_error() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "experiment.corners",
            "{\"schematic\":\"missing\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("unknown schematic 'missing'"), "{message}");
    assert!(message.contains("divider"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_requires_an_active_project_after_argument_validation() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[
            tool_call(
                5,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\"}",
            ),
            // Invalid arguments are reported before the missing project,
            // matching the precedence of `simulate` and its neighbours.
            tool_call(
                6,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[],\"measure\":\"out\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32602);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_persist_stores_each_successful_corner_and_reports_persisted_runs() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let raw = serve_raw(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\",\"2k\",\"3k\"],\"measure\":\"out\",\"persist\":true}",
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

    let persisted = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted.len(), 3);
    let run_ids: Vec<String> = persisted
        .iter()
        .map(|run| run.as_str().expect("persisted run id").to_string())
        .collect();
    // Three distinct referenced corner values store three distinct runs.
    let mut distinct = run_ids.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 3, "run ids: {run_ids:?}");

    // Every persisted run is an ordinary result-store run whose `out`
    // signal equals its corner value, and the store lists exactly them.
    let expected = [0.5, 1.0 / 3.0, 0.25];
    for (run_id, expected_value) in run_ids.iter().zip(expected) {
        let stored = ResultStore::open(&root.join(".icstudio/results").join(run_id))
            .expect("persisted corner run opens");
        assert_eq!(stored.manifest().run_id, *run_id);
        assert_eq!(stored.manifest().analysis, "op");
        let signal = stored.signals().get("out").expect("out signal");
        assert_eq!(signal.values.len(), 1);
        assert!(
            (signal.values[0] - expected_value).abs() < 1e-6,
            "run {run_id} out {} vs corner {expected_value}",
            signal.values[0]
        );
    }
    let mut listed = ResultStore::list(&root.join(".icstudio/results")).unwrap();
    listed.sort();
    assert_eq!(listed, distinct);

    // The stored schematic itself is untouched by the persisted corners.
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
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\",\"2k\",\"3k\"],\"measure\":\"out\",\"persist\":false}",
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
fn corners_without_persist_stores_nothing() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\",\"2k\",\"3k\"],\"measure\":\"out\"}",
        )],
    );
    let body = structured(&responses[0]);
    assert!(body.get("persistedRuns").is_none());
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_persist_with_unknown_measure_node_returns_all_nulls_and_stores_nothing() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\",\"2k\",\"3k\"],\"measure\":\"missing-node\",\
             \"persist\":true}",
        )],
    );
    // Structured partial results, as without persist: the tool succeeds,
    // every corner fails on the measure probe, and no run is stored.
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
fn corners_persist_wrong_type_is_invalid_before_the_active_project_check() {
    let root = parameterized_divider_project();
    // Wrong-typed `persist` is a `-32602` even with no active project.
    let unconfigured = McpServer::new(root.clone(), None);
    let responses = serve(
        &unconfigured,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"persist\":\"yes\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);

    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                2,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",\"persist\":1}",
            ),
            tool_call(
                3,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",\"persist\":null}",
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
fn corners_tool_list_entry_mirrors_the_simulate_annotations() {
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
    let find = |name: &str| {
        tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some(name))
            .unwrap_or_else(|| panic!("{name} tool"))
    };
    let corners = find("experiment.corners");
    let simulate = find("simulate");
    // The annotations mirror the `simulate` tool exactly.
    assert_eq!(corners.get("annotations"), simulate.get("annotations"));
    let annotations = corners.get("annotations").expect("annotations");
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

    // The schema requires all four arguments and bounds `values` to the
    // same 64-value cap the handler enforces.
    let schema = corners.get("inputSchema").expect("inputSchema");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic", "param", "values", "measure"]);
    let values = schema
        .get("properties")
        .and_then(|properties| properties.get("values"))
        .expect("values property");
    assert_eq!(
        values.get("type").and_then(JsonValue::as_str),
        Some("array")
    );
    assert_eq!(
        values
            .get("items")
            .and_then(|items| items.get("type"))
            .and_then(JsonValue::as_str),
        Some("string")
    );
    assert_eq!(values.get("minItems").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(values.get("maxItems").and_then(JsonValue::as_i64), Some(64));
    // `persist` is an optional boolean (not required), documented with
    // the measure-first semantics.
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
    let description = corners
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    assert!(description.contains("persistedRuns"), "{description}");
    let _ = std::fs::remove_dir_all(root);
}
