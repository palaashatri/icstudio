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

/// A resistor-load NMOS stage: 1.8 V through `rval` (default 10k, the
/// swept schematic parameter) to drain `d`, gate biased at 0.6 V, source
/// grounded. This is the BSIM4 temperature fixture the CLI/MCP `simulate`
/// temperature tests use; `experiment.corners` itself pins the default
/// Level-1 model package (see the temperature test below).
fn bsim_divider() -> Schematic {
    Schematic::new("bsimnmos")
        .unwrap()
        .with_port("d")
        .unwrap()
        .with_parameter("rval", "10k")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("VG", DeviceKind::VoltageSource, nets(&["g", "0"]), "0.6").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("RD", DeviceKind::Resistor, nets(&["vdd", "d"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MN",
                DeviceKind::Mosfet,
                nets(&["d", "g", "0", "0"]),
                "nmos",
            )
            .unwrap(),
        )
        .unwrap()
}

fn bsim_divider_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "corners-bsim-divider-demo",
        icstudio_project::ObjectId::new(0x3333_4444_5555_6666, 0x7777_8888_9999_aaaa),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &bsim_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

/// A divider whose rail is the named voltage source `VDD` at 1.8 V:
/// R1/R2 (both `rval`/`r2val` at `1k`) divide `vdd` onto `out`, so at
/// nominal values `out` is analytically half the `VDD` value --
/// 0.9 V absent any override, 0.45 V under a 0.9 V supply override,
/// and 0 V under an explicit 0.0 V override.
fn supply_divider() -> Schematic {
    Schematic::new("supplydivider")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_parameter("r2val", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["vdd", "out"]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "r2val").unwrap(),
        )
        .unwrap()
}

fn supply_divider_project() -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "corners-supply-divider-demo",
        icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &supply_divider()).unwrap();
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

fn simulate_node_voltage(summary: &JsonValue, node: &str) -> f64 {
    summary
        .get("nodeVoltages")
        .expect("node voltages")
        .as_array()
        .expect("node voltage array")
        .iter()
        .find(|entry| entry.get("node").and_then(JsonValue::as_str) == Some(node))
        .and_then(|entry| entry.get("voltage"))
        .and_then(JsonValue::as_f64)
        .unwrap_or_else(|| panic!("node '{node}' has no voltage"))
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
    // Not read-only (unlike `simulate`): a completed run appends
    // one history line.
    assert_eq!(
        simulate.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    let annotations = corners.get("annotations").expect("annotations");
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

#[test]
fn corners_temperature_celsius_bsim_card_direction_and_level1_run_identity() {
    // Direction derived from the BSIM4 demo card fields, as in the
    // CLI/MCP `simulate` temperature tests: KT1 = -1e-3 V/K lowers Vth
    // by ~98 mV at 125 C (98 K above the card's 300.15 K nominal), while
    // UTE = -1.5 scales mobility by (398.15/300.15)^-1.5 ~= 0.65. At
    // this fixture's bias (Vg = 0.6 V, drain near 1.4 V, nominal
    // overdrive ~0.22 V) the overdrive growth outweighs the mobility
    // factor, so under the BSIM4 package the drain current rises and
    // the drain node, pulled up through RD, falls.
    let package = icstudio_models::DeviceModelPackage::open_demo_bsim4();
    let card = match package.device("nmos") {
        Some(icstudio_models::DeviceModel::Bsim4(card)) => card,
        other => panic!("open_demo_bsim4 nmos must be a BSIM4 card: {other:?}"),
    };
    assert!(card.kt1 < 0.0, "KT1 {} must lower Vth when hot", card.kt1);
    assert!(
        card.ute < 0.0,
        "UTE {} must lower mobility when hot",
        card.ute
    );
    let hot_kelvin = 125.0 + 273.15;
    let vth_shift = card.kt1 * (hot_kelvin - card.temperature_k);
    assert!(
        (vth_shift + 0.098).abs() < 1e-6,
        "Vth shift at 125 C: {vth_shift}"
    );
    let mobility_factor = (hot_kelvin / card.temperature_k).powf(card.ute);
    assert!(
        (0.6..0.7).contains(&mobility_factor),
        "mobility factor at 125 C: {mobility_factor}"
    );

    let root = bsim_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // The model-predicted direction, exercised through `simulate`,
    // which (unlike `experiment.corners`) can select the BSIM4 package:
    // hot drain falls well below the nominal drain.
    let sim_responses = serve(
        &server,
        &[
            tool_call(
                1,
                "simulate",
                "{\"name\":\"bsimnmos\",\"analysis\":\"op\",\
                 \"modelPackage\":\"open_demo_bsim4\"}",
            ),
            tool_call(
                2,
                "simulate",
                "{\"name\":\"bsimnmos\",\"analysis\":\"op\",\
                 \"modelPackage\":\"open_demo_bsim4\",\"temperatureCelsius\":125}",
            ),
        ],
    );
    let nominal_drain = simulate_node_voltage(structured(&sim_responses[0]), "d");
    let hot_drain = simulate_node_voltage(structured(&sim_responses[1]), "d");
    assert!(
        hot_drain < nominal_drain - 0.05,
        "BSIM4 hot drain {hot_drain} should fall well below nominal {nominal_drain}"
    );

    // Documented deviation for `experiment.corners` itself: the tool
    // pins the default `open_demo_level1` model package and has no
    // model-package surface in the shared spec, and the Level-1 card
    // has no temperature coefficient. So at 125 C the corners values
    // and summary are unchanged from the absent-temperature run, while
    // the temperature is still threaded (not dropped): it folds into
    // each persisted run's identity, exactly as for `simulate`.
    let responses = serve(
        &server,
        &[
            tool_call(
                3,
                "experiment.corners",
                "{\"schematic\":\"bsimnmos\",\"param\":\"rval\",\
                 \"values\":[\"10k\"],\"measure\":\"d\",\"persist\":true}",
            ),
            tool_call(
                4,
                "experiment.corners",
                "{\"schematic\":\"bsimnmos\",\"param\":\"rval\",\
                 \"values\":[\"10k\"],\"measure\":\"d\",\"persist\":true,\
                 \"temperatureCelsius\":125}",
            ),
        ],
    );
    let default_body = structured(&responses[0]).clone();
    let hot_body = structured(&responses[1]).clone();
    for body in [&default_body, &hot_body] {
        assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
        // No new output field: the shape is the legacy corners shape.
        assert!(body.get("temperatureCelsius").is_none(), "{body:?}");
        assert!(body.get("temperatureK").is_none(), "{body:?}");
        assert!(body.get("temperature").is_none(), "{body:?}");
    }
    let default_values = corner_values(&default_body);
    let hot_values = corner_values(&hot_body);
    assert_eq!(hot_values, default_values);
    let drain = default_values[0];
    assert!(
        (0.0..1.8).contains(&drain),
        "Level-1 drain bias {drain} must sit between ground and the 1.8 V rail"
    );
    // Summaries are the runs' summaries: count 1 over the single corner,
    // mean equal to the (unchanged, Level-1) measured value in both.
    for body in [&default_body, &hot_body] {
        let summary = body.get("summary").expect("summary object");
        assert_eq!(summary.get("count").and_then(JsonValue::as_i64), Some(1));
        assert_eq!(summary.get("mean").and_then(JsonValue::as_f64), Some(drain));
    }
    let persisted = |body: &JsonValue| {
        body.get("persistedRuns")
            .and_then(JsonValue::as_array)
            .expect("persistedRuns array")[0]
            .as_str()
            .expect("persisted run id")
            .to_string()
    };
    let default_run = persisted(&default_body);
    let hot_run = persisted(&hot_body);
    assert!(default_run.starts_with("bsimnmos-op-"), "{default_run}");
    assert!(hot_run.starts_with("bsimnmos-op-"), "{hot_run}");
    assert_ne!(
        hot_run, default_run,
        "a present temperatureCelsius must fold into the persisted run identity"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_temperature_celsius_rejects_bad_values_before_the_active_project_check() {
    let root = parameterized_divider_project();
    // No active project: every bad temperature is still `-32602` naming
    // `temperatureCelsius` (before `-32003`), and a valid one reaches
    // the `-32003` check.
    let unconfigured = McpServer::new(root.clone(), None);
    let bad_temperatures = ["-300", "-273.15", "\"abc\"", "\"hot\"", "1e999", "null"];
    let mut requests: Vec<String> = bad_temperatures
        .iter()
        .enumerate()
        .map(|(index, temperature)| {
            tool_call(
                10 + index as u64,
                "experiment.corners",
                &format!(
                    "{{\"schematic\":\"divider\",\"param\":\"rval\",\
                     \"values\":[\"1k\"],\"measure\":\"out\",\
                     \"temperatureCelsius\":{temperature}}}"
                ),
            )
        })
        .collect();
    requests.push(tool_call(
        99,
        "experiment.corners",
        "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\
         \"measure\":\"out\",\"temperatureCelsius\":125}",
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
fn corners_tool_list_entry_advertises_temperature_celsius() {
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
    let corners = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("experiment.corners"))
        .expect("experiment.corners tool");
    let schema = corners.get("inputSchema").expect("inputSchema");
    // Optional (not required), a number, described as Celsius converted
    // to kelvin for the measure runs.
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic", "param", "values", "measure"]);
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

#[test]
fn corners_model_package_bsim4_electrical_direction_and_temperature_compose() {
    // Card-derived hot direction (derived in full in the temperature
    // test above): KT1 < 0 lowers Vth ~98 mV at 125 C and UTE < 0
    // scales mobility by ~0.65, netting a risen drain current and a
    // fallen drain node at this bias.
    let package = icstudio_models::DeviceModelPackage::open_demo_bsim4();
    let card = match package.device("nmos") {
        Some(icstudio_models::DeviceModel::Bsim4(card)) => card,
        other => panic!("open_demo_bsim4 nmos must be a BSIM4 card: {other:?}"),
    };
    assert!(
        card.kt1 < 0.0 && card.ute < 0.0,
        "KT1 {} UTE {}",
        card.kt1,
        card.ute
    );
    let hot_kelvin = 125.0 + 273.15;
    assert!(
        ((card.kt1 * (hot_kelvin - card.temperature_k)) + 0.098).abs() < 1e-6,
        "Vth shift at 125 C must be about -98 mV"
    );
    assert!(
        (0.6..0.7).contains(&(hot_kelvin / card.temperature_k).powf(card.ute)),
        "mobility factor at 125 C must be about 0.65"
    );

    let root = bsim_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Direction reference at the fixture's default bias, through
    // `simulate`: BSIM4's drain sits above Level-1's, and the BSIM4
    // hot drain falls well below its nominal drain.
    let sim_responses = serve(
        &server,
        &[
            tool_call(1, "simulate", "{\"name\":\"bsimnmos\",\"analysis\":\"op\"}"),
            tool_call(
                2,
                "simulate",
                "{\"name\":\"bsimnmos\",\"analysis\":\"op\",\
                 \"modelPackage\":\"open_demo_bsim4\"}",
            ),
            tool_call(
                3,
                "simulate",
                "{\"name\":\"bsimnmos\",\"analysis\":\"op\",\
                 \"modelPackage\":\"open_demo_bsim4\",\"temperatureCelsius\":125}",
            ),
        ],
    );
    let sim_level1 = simulate_node_voltage(structured(&sim_responses[0]), "d");
    let sim_bsim4 = simulate_node_voltage(structured(&sim_responses[1]), "d");
    let sim_hot = simulate_node_voltage(structured(&sim_responses[2]), "d");
    assert!(
        sim_bsim4 > sim_level1 + 0.01,
        "BSIM4 drain {sim_bsim4} must sit above Level-1 drain {sim_level1}"
    );
    assert!(
        sim_hot < sim_bsim4 - 0.05,
        "BSIM4 hot drain {sim_hot} should fall well below nominal {sim_bsim4}"
    );

    let sweep = |suffix: &str| {
        format!(
            "{{\"schematic\":\"bsimnmos\",\"param\":\"rval\",\
             \"values\":[\"5k\",\"10k\",\"20k\"],\"measure\":\"d\"{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(10, "experiment.corners", &sweep("")),
            tool_call(
                11,
                "experiment.corners",
                &sweep(",\"modelPackage\":\"open_demo_bsim4\""),
            ),
            tool_call(
                12,
                "experiment.corners",
                &sweep(",\"modelPackage\":\"open_demo_bsim4\",\"temperatureCelsius\":125"),
            ),
        ],
    );
    let level1_values = corner_values(structured(&responses[0]));
    let bsim4_values = corner_values(structured(&responses[1]));
    let hot_values = corner_values(structured(&responses[2]));
    for body in [
        structured(&responses[0]),
        structured(&responses[1]),
        structured(&responses[2]),
    ] {
        assert!(body.get("modelPackage").is_none(), "{body:?}");
        assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
    }
    // Every swept corner moves Level-1 -> BSIM4 in the `simulate`
    // direction (the package is electrically real in the sweep, not
    // just at the default bias).
    for (level1, bsim4) in level1_values.iter().zip(&bsim4_values) {
        assert_eq!(
            bsim4 > level1,
            sim_bsim4 > sim_level1,
            "corner Level-1 {level1} vs BSIM4 {bsim4}"
        );
        assert!(
            (bsim4 - level1).abs() > 0.005,
            "corner Level-1 {level1} vs BSIM4 {bsim4} must differ materially"
        );
    }
    // BSIM4 + 125 C composes: every hot corner falls in the
    // card-derived direction from its nominal BSIM4 value.
    for (nominal, hot) in bsim4_values.iter().zip(&hot_values) {
        assert!(
            *hot < *nominal - 0.02,
            "hot BSIM4 corner {hot} should fall below nominal {nominal}"
        );
    }

    // Absent/explicit Level-1 is byte-identical legacy, persisted run
    // identity included (spice always folds the model package in).
    let responses = serve(
        &server,
        &[
            tool_call(
                20,
                "experiment.corners",
                "{\"schematic\":\"bsimnmos\",\"param\":\"rval\",\
                 \"values\":[\"10k\"],\"measure\":\"d\",\"persist\":true}",
            ),
            tool_call(
                21,
                "experiment.corners",
                "{\"schematic\":\"bsimnmos\",\"param\":\"rval\",\
                 \"values\":[\"10k\"],\"measure\":\"d\",\"persist\":true,\
                 \"modelPackage\":\"open_demo_level1\"}",
            ),
            tool_call(
                22,
                "experiment.corners",
                "{\"schematic\":\"bsimnmos\",\"param\":\"rval\",\
                 \"values\":[\"10k\"],\"measure\":\"d\",\"persist\":true,\
                 \"modelPackage\":\"open_demo_bsim4\"}",
            ),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    assert_ne!(
        structured(&responses[2]).get("persistedRuns"),
        structured(&responses[0]).get("persistedRuns"),
        "the model package must fold into the persisted run identity"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_supply_pair_overrides_the_named_source_and_absent_is_legacy() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let sweep = |suffix: &str| {
        format!(
            "{{\"schematic\":\"supplydivider\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"persist\":true{suffix}}}"
        )
    };
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.corners", &sweep("")),
            tool_call(
                2,
                "experiment.corners",
                &sweep(",\"supplySource\":\"VDD\",\"supplyVolts\":0.9"),
            ),
            tool_call(
                3,
                "experiment.corners",
                &sweep(",\"supplySource\":\"VDD\",\"supplyVolts\":0.0"),
            ),
            tool_call(
                4,
                "experiment.corners",
                &sweep(",\"supplySource\":\"VDD\",\"supplyVolts\":-1.8"),
            ),
        ],
    );
    // Absent pair is the legacy measurement (half of the netlist
    // 1.8 V rail); the pair overrides VDD electrically in the measure
    // and the persisted re-run (half of the override, analytic).
    let expected = [0.9, 0.45, 0.0, -0.9];
    let mut run_ids = Vec::new();
    for (response, expected_value) in responses.iter().zip(expected) {
        let body = structured(response);
        assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(0));
        let values = corner_values(body);
        assert_eq!(values.len(), 1);
        assert!(
            (values[0] - expected_value).abs() < 1e-6,
            "corner {} vs analytic {expected_value}",
            values[0]
        );
        // No new output field: the shape is the legacy corners shape.
        assert!(body.get("supplySource").is_none(), "{body:?}");
        assert!(body.get("supplyVolts").is_none(), "{body:?}");
        let persisted = body
            .get("persistedRuns")
            .and_then(JsonValue::as_array)
            .expect("persistedRuns array");
        run_ids.push(persisted[0].as_str().expect("persisted run id").to_string());
    }
    // Every supply configuration folds into the persisted run
    // identity, explicit 0.0 included, so all four runs differ. The
    // persisted override run stores the overridden measurement.
    let mut distinct = run_ids.clone();
    distinct.sort();
    distinct.dedup();
    assert_eq!(distinct.len(), 4, "run ids: {run_ids:?}");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_ids[1]))
        .expect("persisted supply corner run opens");
    let signal = stored.signals().get("out").expect("out signal");
    assert!((signal.values[0] - 0.45).abs() < 1e-6, "{signal:?}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_supply_pairing_and_types_are_rejected_before_the_active_project_check() {
    let root = supply_divider_project();
    // No active project: every bad supply argument is still `-32602`
    // naming the argument or its missing partner (before `-32003`),
    // and a valid pair reaches the `-32003` check.
    let unconfigured = McpServer::new(root.clone(), None);
    let base = "{\"schematic\":\"supplydivider\",\"param\":\"rval\",\
                \"values\":[\"1k\"],\"measure\":\"out\"";
    let cases: Vec<(String, &str)> = [
        // Exactly one present: names the missing partner.
        (format!("{base},\"supplySource\":\"VDD\"}}"), "supplyVolts"),
        (format!("{base},\"supplyVolts\":0.9}}"), "supplySource"),
        // Both present, bad `supplySource` (wrong type, null, empty).
        (
            format!("{base},\"supplySource\":42,\"supplyVolts\":0.9}}"),
            "supplySource",
        ),
        (
            format!("{base},\"supplySource\":null,\"supplyVolts\":0.9}}"),
            "supplySource",
        ),
        (
            format!("{base},\"supplySource\":\"\",\"supplyVolts\":0.9}}"),
            "supplySource",
        ),
        // Both present, bad `supplyVolts` (wrong type, null, non-finite).
        (
            format!("{base},\"supplySource\":\"VDD\",\"supplyVolts\":\"0.9\"}}"),
            "supplyVolts",
        ),
        (
            format!("{base},\"supplySource\":\"VDD\",\"supplyVolts\":null}}"),
            "supplyVolts",
        ),
        (
            format!("{base},\"supplySource\":\"VDD\",\"supplyVolts\":1e999}}"),
            "supplyVolts",
        ),
    ]
    .into_iter()
    .collect();
    let mut requests: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(index, (arguments, _))| {
            tool_call(10 + index as u64, "experiment.corners", arguments)
        })
        .collect();
    requests.push(tool_call(
        99,
        "experiment.corners",
        &format!("{base},\"supplySource\":\"VDD\",\"supplyVolts\":0.9}}"),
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
            message.contains(cases[index].1),
            "case {} should name {}: {message}",
            cases[index].0,
            cases[index].1
        );
    }
    // The unpaired errors name the partnership explicitly.
    assert!(error_message(&responses[0]).contains("must be given together"));
    assert!(error_message(&responses[1]).contains("must be given together"));
    assert_eq!(error_code(&responses[responses.len() - 1]), -32003);
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_supply_unknown_source_surfaces_the_spice_error_and_persists_nothing() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.corners",
            "{\"schematic\":\"supplydivider\",\"param\":\"rval\",\
             \"values\":[\"1k\"],\"measure\":\"out\",\"persist\":true,\
             \"supplySource\":\"NOPE\",\"supplyVolts\":0.9}",
        )],
    );
    // The spice named refusal surfaces as-is in the corner's error
    // slot (the sweep still succeeds structurally), the measure
    // failure aborts before the persist re-run, so nothing is stored.
    let body = structured(&responses[0]);
    assert_eq!(body.get("failed").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(body.get("summary"), Some(&JsonValue::Null));
    let corners = body
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    assert_eq!(corners.len(), 1);
    assert_eq!(corners[0].get("value"), Some(&JsonValue::Null));
    let error = corners[0]
        .get("error")
        .and_then(JsonValue::as_str)
        .expect("corner error");
    assert!(
        error.contains("unknown voltage source 'NOPE'"),
        "spice error surfaced as-is: {error}"
    );
    let persisted = body
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted[..], [JsonValue::Null]);
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_saved_supply_pair_persist_run_equals_the_direct_call() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"corners-supply\",\"spec\":{\"kind\":\"corners\",\"spec\":\
             {\"schematic\":\"supplydivider\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",\"supplySource\":\"VDD\",\"supplyVolts\":0.9,\
             \"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"corners-supply\"}"),
            tool_call(
                3,
                "experiment.corners",
                "{\"schematic\":\"supplydivider\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",\"persist\":true,\
                 \"supplySource\":\"VDD\",\"supplyVolts\":0.9}",
            ),
            tool_call(
                4,
                "experiment.corners",
                "{\"schematic\":\"supplydivider\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",\"persist\":true}",
            ),
        ],
    );
    // The saved supply run is exactly the direct supply call,
    // persisted run id included; the absent-pair run differs.
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    let values = corner_values(structured(&responses[0]));
    assert!(
        (values[0] - 0.45).abs() < 1e-6,
        "saved supply value {values:?}"
    );
    assert_ne!(
        structured(&responses[2]).get("persistedRuns"),
        structured(&responses[0]).get("persistedRuns"),
        "the supply pair must fold into the persisted run identity"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_tool_list_advertises_the_supply_pair_after_model_package() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let raw = serve_raw(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let response = parse(raw.lines().next().expect("one response line")).unwrap();
    let tools = response
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let corners = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("experiment.corners"))
        .expect("experiment.corners tool");
    let schema = corners.get("inputSchema").expect("inputSchema");
    // Optional (not required): a string source and a number voltage.
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic", "param", "values", "measure"]);
    let properties = schema.get("properties").expect("properties");
    let source = properties
        .get("supplySource")
        .expect("supplySource property");
    assert_eq!(
        source.get("type").and_then(JsonValue::as_str),
        Some("string")
    );
    let volts = properties.get("supplyVolts").expect("supplyVolts property");
    assert_eq!(
        volts.get("type").and_then(JsonValue::as_str),
        Some("number")
    );
    // Placed after modelPackage in the schema text, inside the
    // experiment.corners entry.
    let entry_start = raw.find("\"experiment.corners\"").expect("corners entry");
    let entry = &raw[entry_start..];
    let model_package = entry
        .find("\"modelPackage\"")
        .expect("modelPackage property");
    let supply_source = entry
        .find("\"supplySource\"")
        .expect("supplySource property");
    let supply_volts = entry.find("\"supplyVolts\"").expect("supplyVolts property");
    assert!(
        model_package < supply_source && supply_source < supply_volts,
        "supply pair must follow modelPackage: {model_package}, {supply_source}, {supply_volts}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corners_supply_history_descriptor_appends_last_after_model_package() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.corners",
                "{\"schematic\":\"supplydivider\",\"param\":\"rval\",\
                 \"values\":[\"1k\"],\"measure\":\"out\",\
                 \"temperatureCelsius\":125,\"modelPackage\":\"open_demo_bsim4\",\
                 \"supplySource\":\"VDD\",\"supplyVolts\":0.9}",
            ),
            tool_call(
                2,
                "experiment.history",
                "{\"schematic\":\"supplydivider\",\"kind\":\"corners\"}",
            ),
        ],
    );
    let values = corner_values(structured(&responses[0]));
    assert!((values[0] - 0.45).abs() < 1e-6, "supply value {values:?}");
    // The recorded inputHash is the legacy descriptor extended with
    // temperature, then modelPackage, then the supply pair LAST.
    let legacy = icstudio_project::experiment_history_corners_descriptor(
        "supplydivider",
        "rval",
        &["1k".to_string()],
        "out",
    );
    let mut expected = legacy.trim_end_matches('}').to_string();
    expected.push_str(&format!(
        ",\"temperatureCelsius\":{},\"modelPackage\":\"open_demo_bsim4\",\
         \"supplySource\":\"VDD\",\"supplyVolts\":{}}}",
        icstudio_project::experiment_history_number(125.0),
        icstudio_project::experiment_history_number(0.9)
    ));
    let expected_hash = icstudio_project::experiment_history_input_hash(&expected);
    let entries = structured(&responses[1])
        .get("entries")
        .and_then(JsonValue::as_array)
        .expect("history entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0].get("inputHash").and_then(JsonValue::as_str),
        Some(expected_hash.as_str()),
        "supply-extended descriptor: {expected}"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_save_accepts_the_supply_pair_on_other_kinds_and_refuses_unpaired_on_corners() {
    let root = supply_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // The supply pair is valid on every kind: the shared
            // validator accepts the full pair on montecarlo.
            tool_call(
                1,
                "experiment.save",
                "{\"name\":\"mc-supply\",\"spec\":{\"kind\":\"montecarlo\",\"spec\":\
                 {\"schematic\":\"supplydivider\",\"measure\":\"out\",\"seed\":42,\
                 \"samples\":2,\"variations\":[{\"parameter\":\"rval\",\
                 \"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"supplySource\":\"VDD\",\"supplyVolts\":0.9}}}",
            ),
            // Unpaired on corners: refused naming the missing partner
            // (at save, by the shared validator; synthesis/open name
            // it identically for a spec that reaches them unvalidated).
            tool_call(
                2,
                "experiment.save",
                "{\"name\":\"corners-unpaired\",\"spec\":{\"kind\":\"corners\",\"spec\":\
                 {\"schematic\":\"supplydivider\",\"param\":\"rval\",\"values\":[\"1k\"],\
                 \"measure\":\"out\",\"supplySource\":\"VDD\"}}}",
            ),
        ],
    );
    let saved = structured(&responses[0]);
    assert_eq!(
        saved.get("name").and_then(JsonValue::as_str),
        Some("mc-supply")
    );
    assert_eq!(
        saved.get("kind").and_then(JsonValue::as_str),
        Some("montecarlo")
    );
    assert_eq!(error_code(&responses[1]), -32602, "{responses:?}");
    assert!(error_message(&responses[1]).contains("supplyVolts"));
    // Only the accepted montecarlo save stored anything; the unpaired
    // corners save was refused and stored nothing.
    let responses = serve(&server, &[tool_call(3, "experiment.list", "{}")]);
    let experiments = structured(&responses[0])
        .get("experiments")
        .and_then(JsonValue::as_array)
        .expect("experiments array");
    assert_eq!(experiments.len(), 1, "{experiments:?}");
    assert_eq!(
        experiments[0].get("name").and_then(JsonValue::as_str),
        Some("mc-supply")
    );
    let _ = std::fs::remove_dir_all(root);
}
