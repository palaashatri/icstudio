//! MCP `experiment.sensitivity`: relative sensitivities of a stored
//! divider's output node with respect to its declared parameters, the
//! sorted output order, the non-finite (`null` + `nonFinite`) zero-output
//! representation, whole-call failures, and the documented error codes
//! (`-32602` invalid arguments, `-32001` unknown schematic / evaluation
//! failure, `-32003` no active project), mirroring the CLI
//! `experiment sensitivity` command.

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
        "icstudio-mcp-experiment-sensitivity-{}-{}",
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
/// schematic parameters `rval`/`r2val` (both `1k`), so `out` is 0.5 V.
fn parameterized_divider(rval: &str) -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("rval", rval)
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
fn parameterized_divider_project(rval: &str) -> PathBuf {
    let root = unique_temp();
    icstudio_project::ProjectStore::create(
        &root,
        "sensitivity-divider-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider(rval)).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

#[test]
fn sensitivity_reports_analytic_divider_sensitivities_in_sorted_order() {
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"rval\",\"r2val\"]}",
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("schematic").and_then(JsonValue::as_str),
        Some("divider")
    );
    assert_eq!(body.get("measure").and_then(JsonValue::as_str), Some("out"));
    assert_eq!(body.get("stepScale").and_then(JsonValue::as_f64), Some(1.0));

    // The 1k/1k divider at 1 V in: out = r2/(rval+r2) = 0.5.
    //   d(out)/d(rval) = -r2/(rval+r2)^2 = -1000/4e6 = -2.5e-4, so the
    //     relative sensitivity is -2.5e-4 * 1000 / 0.5 = -0.5.
    //   d(out)/d(r2val) = rval/(rval+r2)^2 = +2.5e-4, relative +0.5.
    // The parameters are requested in reverse sorted order to prove the
    // output follows the library's sorted order, not the request order.
    // Tolerances are derived from the actual run on this fixture
    // (measured nominal output 0.49999999975, r2val sensitivity
    // 0.4999999997511354 with gradient 0.0002499999997505677, rval
    // sensitivity -0.5000000003056924 with gradient
    // -0.00025000000002784617): the largest deviation from analytic is
    // ~3.1e-10 (the rval sensitivity), so the assertions use 1e-6 on
    // sensitivities/gradients/nominal, a >1000x margin over the measured
    // deviation for the central difference with h ~= 1e-6 * 1001 and the
    // Moderate-accuracy OP solve.
    let nominal = body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .expect("nominal output");
    assert!(
        (nominal - 0.5).abs() < 1e-6,
        "nominal {nominal} (body: {body:?})"
    );
    let entries = body
        .get("sensitivities")
        .and_then(JsonValue::as_array)
        .expect("sensitivities array");
    assert_eq!(entries.len(), 2, "{body:?}");
    // Sorted parameter order: r2val before rval ('2' < 'v').
    let names: Vec<&str> = entries
        .iter()
        .map(|entry| {
            entry
                .get("parameter")
                .and_then(JsonValue::as_str)
                .expect("entry parameter")
        })
        .collect();
    assert_eq!(names, ["r2val", "rval"], "{body:?}");
    for (entry, expected_gradient, expected_value) in
        [(&entries[0], 2.5e-4, 0.5), (&entries[1], -2.5e-4, -0.5)]
    {
        let gradient = entry
            .get("gradient")
            .and_then(JsonValue::as_f64)
            .expect("entry gradient");
        assert!(
            (gradient - expected_gradient).abs() < 1e-6,
            "gradient {gradient} vs analytic {expected_gradient} (body: {body:?})"
        );
        let entry_nominal = entry
            .get("nominal")
            .and_then(JsonValue::as_f64)
            .expect("entry nominal");
        assert!(
            (entry_nominal - 1000.0).abs() < 1e-9,
            "entry nominal {entry_nominal} (body: {body:?})"
        );
        let value = entry
            .get("value")
            .and_then(JsonValue::as_f64)
            .expect("entry value");
        assert!(
            (value - expected_value).abs() < 1e-6,
            "value {value} vs analytic {expected_value} (body: {body:?})"
        );
        assert_eq!(
            entry.get("nonFinite"),
            Some(&JsonValue::Bool(false)),
            "{body:?}"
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
    assert_eq!(
        stored.parameters().get("r2val").map(String::as_str),
        Some("1k")
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_zero_output_uses_null_with_nonfinite_marker() {
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"0\",\
             \"parameters\":[\"rval\"]}",
        )],
    );
    // Measuring the ground node `0` gives a nominal output of exactly
    // 0 V and a zero gradient for every parameter, so the library's
    // relative sensitivity is 0 * 1000 / 0 = NaN (IEEE). The documented
    // representation is `"value":null` with `"nonFinite":true` (never an
    // invalid JSON number).
    let body = structured(&responses[0]);
    assert_eq!(body.get("nominal").and_then(JsonValue::as_f64), Some(0.0));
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
    assert_eq!(entry.get("value"), Some(&JsonValue::Null), "{body:?}");
    assert_eq!(
        entry.get("nonFinite"),
        Some(&JsonValue::Bool(true)),
        "{body:?}"
    );
    assert_eq!(entry.get("gradient").and_then(JsonValue::as_f64), Some(0.0));
    assert_eq!(
        entry.get("nominal").and_then(JsonValue::as_f64),
        Some(1000.0)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_rejects_undeclared_parameters_naming_the_declared_ones() {
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"nope\"]}",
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
fn sensitivity_rejects_duplicate_bad_step_scale_and_bad_parameter_shapes() {
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let many = (0..65).map(|_| "\"rval\"").collect::<Vec<_>>().join(",");
    let arguments = [
        // Duplicate parameters.
        "{\"schematic\":\"divider\",\"measure\":\"out\",\
         \"parameters\":[\"rval\",\"r2val\",\"rval\"]}",
        // Bad stepScale values: zero, negative, wrong type, null.
        "{\"schematic\":\"divider\",\"measure\":\"out\",\
         \"parameters\":[\"rval\"],\"stepScale\":0}",
        "{\"schematic\":\"divider\",\"measure\":\"out\",\
         \"parameters\":[\"rval\"],\"stepScale\":-1}",
        "{\"schematic\":\"divider\",\"measure\":\"out\",\
         \"parameters\":[\"rval\"],\"stepScale\":\"2\"}",
        "{\"schematic\":\"divider\",\"measure\":\"out\",\
         \"parameters\":[\"rval\"],\"stepScale\":null}",
        // Empty array.
        "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[]}",
        // Empty string entries.
        "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"\"]}",
        "{\"schematic\":\"divider\",\"measure\":\"out\",\
         \"parameters\":[\"rval\",\"\"]}",
        // Non-string entry.
        "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[1]}",
        // Missing and wrong-typed `parameters`.
        "{\"schematic\":\"divider\",\"measure\":\"out\"}",
        "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":\"rval\"}",
        // Empty strings for the other required fields.
        "{\"schematic\":\"\",\"measure\":\"out\",\"parameters\":[\"rval\"]}",
        "{\"schematic\":\"divider\",\"measure\":\"\",\"parameters\":[\"rval\"]}",
    ];
    let mut requests: Vec<String> = arguments
        .iter()
        .enumerate()
        .map(|(index, arguments)| tool_call(10 + index as u64, "experiment.sensitivity", arguments))
        .collect();
    let too_many =
        format!("{{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[{many}]}}");
    requests.push(tool_call(99, "experiment.sensitivity", &too_many));

    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), requests.len());
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    // The duplicate error names the parameter and says once; the bad
    // numeric stepScale errors name the field; the length error names
    // the bound and the field.
    let duplicate = error_message(&responses[0]);
    assert!(duplicate.contains("duplicate"), "{duplicate}");
    assert!(duplicate.contains("rval"), "{duplicate}");
    assert!(duplicate.contains("once"), "{duplicate}");
    assert!(error_message(&responses[1]).contains("stepScale"));
    assert!(error_message(&responses[2]).contains("stepScale"));
    assert!(error_message(&responses[5]).contains("parameters"));
    assert!(error_message(&responses[6]).contains("parameters"));
    let last = error_message(&responses[responses.len() - 1]);
    assert!(last.contains("parameters"), "{last}");
    assert!(last.contains("at most 64 parameters; got 65"), "{last}");

    // A valid `stepScale` is reported back and still gives the analytic
    // -0.5 for `rval` (tolerance as in the main test).
    let responses = serve(
        &server,
        &[tool_call(
            100,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"rval\"],\"stepScale\":2}",
        )],
    );
    let body = structured(&responses[0]);
    assert_eq!(
        body.get("stepScale").and_then(JsonValue::as_f64),
        Some(2.0),
        "{body:?}"
    );
    let entries = body
        .get("sensitivities")
        .and_then(JsonValue::as_array)
        .expect("sensitivities array");
    let value = entries[0]
        .get("value")
        .and_then(JsonValue::as_f64)
        .expect("entry value");
    assert!(
        (value - (-0.5)).abs() < 1e-6,
        "value {value} vs analytic -0.5 (body: {body:?})"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_unknown_schematic_is_a_named_runtime_error() {
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "experiment.sensitivity",
            "{\"schematic\":\"missing\",\"measure\":\"out\",\
             \"parameters\":[\"rval\"]}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("unknown schematic 'missing'"), "{message}");
    assert!(message.contains("divider"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_unknown_measure_node_fails_the_whole_call() {
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            5,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"missing-node\",\
             \"parameters\":[\"rval\"]}",
        )],
    );
    // No partial sensitivities: the nominal evaluation fails on the
    // unknown node and the whole call is a named `-32001` error.
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(
        message.contains("unknown measure node 'missing-node'"),
        "{message}"
    );
    assert!(message.contains("available:"), "{message}");
    assert!(message.contains("out"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_unparseable_declared_value_is_a_named_runtime_error() {
    let root = parameterized_divider_project("nope");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            6,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"rval\"]}",
        )],
    );
    // `rval` is declared as `nope`, which `parse_spice_value` rejects:
    // the error names the parameter and its string, and no simulation is
    // attempted.
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(message.contains("declared parameter 'rval'"), "{message}");
    assert!(message.contains("'nope'"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_requires_an_active_project_after_argument_validation() {
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[
            tool_call(
                7,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\"]}",
            ),
            // Invalid arguments are reported before the missing project,
            // matching the precedence of `experiment.corners` and
            // `simulate`: duplicates, a bad stepScale, and an empty
            // parameters array are all `-32602` here.
            tool_call(
                8,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\",\"rval\"]}",
            ),
            tool_call(
                9,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\"],\"stepScale\":0}",
            ),
            tool_call(
                10,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[]}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32602);
    assert_eq!(error_code(&responses[2]), -32602);
    assert_eq!(error_code(&responses[3]), -32602);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_tool_list_entry_mirrors_the_corners_annotations() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":11,\"method\":\"tools/list\",\"params\":{}}".to_string()],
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
    let sensitivity = find("experiment.sensitivity");
    let corners = find("experiment.corners");
    let simulate = find("simulate");
    // The annotations mirror `experiment.corners` exactly, but not
    // `simulate`: a completed run appends one history line, so the
    // experiment run tools are not read-only.
    assert_eq!(sensitivity.get("annotations"), corners.get("annotations"));
    assert_eq!(
        simulate.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    let annotations = sensitivity.get("annotations").expect("annotations");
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

    // The schema requires schematic/measure/parameters, bounds
    // `parameters` to the same 64 cap the handler enforces, and defaults
    // `stepScale` to 1.
    let schema = sensitivity.get("inputSchema").expect("inputSchema");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic", "measure", "parameters"]);
    let properties = schema.get("properties").expect("properties");
    let parameters = properties.get("parameters").expect("parameters property");
    assert_eq!(
        parameters.get("type").and_then(JsonValue::as_str),
        Some("array")
    );
    assert_eq!(
        parameters
            .get("items")
            .and_then(|items| items.get("type"))
            .and_then(JsonValue::as_str),
        Some("string")
    );
    assert_eq!(
        parameters.get("minItems").and_then(JsonValue::as_i64),
        Some(1)
    );
    assert_eq!(
        parameters.get("maxItems").and_then(JsonValue::as_i64),
        Some(64)
    );
    let step_scale = properties.get("stepScale").expect("stepScale property");
    assert_eq!(
        step_scale.get("type").and_then(JsonValue::as_str),
        Some("number")
    );
    assert_eq!(
        step_scale.get("default").and_then(JsonValue::as_f64),
        Some(1.0)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_persist_stores_only_the_nominal_run() {
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let raw = serve_raw(
        &server,
        &[tool_call(
            1,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"rval\",\"r2val\"],\"persist\":true}",
        )],
    );
    let response = parse(raw.lines().next().expect("one response line")).unwrap();
    let body = structured(&response);
    assert!(body.get("persistError").is_none(), "{body:?}");
    let run_id = body
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun id")
        .to_string();
    assert!(!run_id.is_empty());
    // `persistedRun` sits immediately after `sensitivities`, the last
    // legacy key. JSON consumers do not depend on key order, but this
    // pins the documented placement.
    let sensitivities_at = raw.find("\"sensitivities\":").expect("sensitivities key");
    let run_at = raw.find("\"persistedRun\":").expect("persistedRun key");
    assert!(sensitivities_at < run_at, "persistedRun placement: {raw}");

    // The persisted run is an ordinary result-store run whose `out`
    // equals the nominal output: only the nominal operating point was
    // re-run persisted, so exactly one run is stored even though two
    // parameters were perturbed (the perturbations never persist).
    let nominal = body
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .expect("nominal output");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .expect("persisted sensitivity run opens");
    assert_eq!(stored.manifest().run_id, run_id);
    assert_eq!(stored.manifest().analysis, "op");
    let signal = stored.signals().get("out").expect("out signal");
    assert_eq!(signal.values.len(), 1);
    assert!(
        (signal.values[0] - nominal).abs() < 1e-9,
        "persisted out {} vs nominal {nominal}",
        signal.values[0]
    );
    assert!(
        (signal.values[0] - 0.5).abs() < 1e-6,
        "persisted out {} vs analytic 0.5",
        signal.values[0]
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
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"rval\",\"r2val\"],\"persist\":false}",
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
fn sensitivity_without_persist_reports_no_persisted_keys_and_stores_nothing() {
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"rval\"]}",
        )],
    );
    let body = structured(&responses[0]);
    assert!(body.get("persistedRun").is_none(), "{body:?}");
    assert!(body.get("persistError").is_none(), "{body:?}");
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_persist_wrong_type_is_invalid_before_the_active_project_check() {
    let root = parameterized_divider_project("1k");
    // Wrong-typed `persist` is a `-32602` even with no active project,
    // matching the precedence of `experiment.corners` and `simulate`.
    let unconfigured = McpServer::new(root.clone(), None);
    let responses = serve(
        &unconfigured,
        &[tool_call(
            1,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"rval\"],\"persist\":\"yes\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);

    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                2,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\"],\"persist\":1}",
            ),
            tool_call(
                3,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\"],\"persist\":null}",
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
fn sensitivity_persist_failure_after_successful_gradients_reports_persist_error() {
    let root = parameterized_divider_project("1k");
    // Block the result store with a regular file where the results
    // directory belongs, so the persisted nominal re-run's store write
    // fails after every gradient succeeded.
    std::fs::create_dir_all(root.join(".icstudio")).unwrap();
    std::fs::write(root.join(".icstudio/results"), b"blocked").unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let raw = serve_raw(
        &server,
        &[tool_call(
            1,
            "experiment.sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"rval\"],\"persist\":true}",
        )],
    );
    let response = parse(raw.lines().next().expect("one response line")).unwrap();
    let body = structured(&response);
    // The call still succeeds: the sensitivities from the successful
    // gradients are reported, with `persistedRun` null and a
    // `persistError` naming the store failure (no run id is invented
    // for a run that was never stored).
    let entries = body
        .get("sensitivities")
        .and_then(JsonValue::as_array)
        .expect("sensitivities array");
    assert_eq!(entries.len(), 1, "{body:?}");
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
fn sensitivity_tool_list_persist_schema_is_an_optional_boolean() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":12,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let sensitivity = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("experiment.sensitivity"))
        .expect("experiment.sensitivity tool");
    let schema = sensitivity.get("inputSchema").expect("inputSchema");
    // `persist` is optional: the required list is unchanged.
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic", "measure", "parameters"]);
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
    let description = sensitivity
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("description");
    assert!(description.contains("persistedRun"), "{description}");
    assert!(description.contains("persistError"), "{description}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn sensitivity_temperature_celsius_values_invariant_but_persisted_run_differ() {
    // Honest bound: this tool pins open_demo_level1 (no temperature
    // dependence), so measured outcomes are invariant; only persisted
    // run identity (and the history descriptor, tested in the history
    // file) changes when `temperatureCelsius` is present.
    let root = parameterized_divider_project("1k");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\",\"r2val\"],\"persist\":true}",
            ),
            tool_call(
                2,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\",\"r2val\"],\"persist\":true,\
                 \"temperatureCelsius\":125}",
            ),
        ],
    );
    let absent = structured(&responses[0]).clone();
    let hot = structured(&responses[1]).clone();
    for body in [&absent, &hot] {
        assert!(body.get("temperatureCelsius").is_none(), "{body:?}");
        assert_eq!(body.get("persistError"), None, "{body:?}");
    }
    for field in ["nominal", "stepScale", "sensitivities"] {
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
fn sensitivity_temperature_celsius_rejects_bad_values_before_the_active_project_check() {
    let root = parameterized_divider_project("1k");
    let unconfigured = McpServer::new(root.clone(), None);
    let bad_temperatures = ["-300", "-273.15", "\"hot\"", "1e999", "null"];
    let mut requests: Vec<String> = bad_temperatures
        .iter()
        .enumerate()
        .map(|(index, temperature)| {
            tool_call(
                10 + index as u64,
                "experiment.sensitivity",
                &format!(
                    "{{\"schematic\":\"divider\",\"measure\":\"out\",\
                     \"parameters\":[\"rval\"],\"temperatureCelsius\":{temperature}}}"
                ),
            )
        })
        .collect();
    requests.push(tool_call(
        99,
        "experiment.sensitivity",
        "{\"schematic\":\"divider\",\"measure\":\"out\",\
         \"parameters\":[\"rval\"],\"temperatureCelsius\":125}",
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
fn sensitivity_tool_list_entry_advertises_temperature_celsius() {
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
    let sensitivity = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("experiment.sensitivity"))
        .expect("experiment.sensitivity tool");
    let schema = sensitivity.get("inputSchema").expect("inputSchema");
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .expect("required array")
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic", "measure", "parameters"]);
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
    assert!(description.contains("evaluation"), "{description}");
    let _ = std::fs::remove_dir_all(root);
}
