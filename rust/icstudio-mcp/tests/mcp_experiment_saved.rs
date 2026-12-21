//! MCP saved-experiment surface: `experiment.save`, `experiment.list`,
//! `experiment.show`, `experiment.delete`, and `experiment.run` over the
//! shared [`icstudio_project::ExperimentStore`], mirroring the CLI
//! `experiment save|list|show|delete|run` semantics and shapes against a
//! stored parameterized divider, with the documented error codes
//! (`-32602` invalid arguments, `-32001` execution/store failures,
//! `-32003` no active project) and the neighbouring tools' annotations.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{ExperimentStore, ProjectStore};
use icstudio_results::ResultStore;
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-experiment-saved-{}-{}",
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

/// V1 drives `in`; R1/R2 divide it onto `out`, taking their values from the
/// schematic parameters `rval`/`r2val` (both `1k`).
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
    ProjectStore::create(
        &root,
        "saved-divider-demo",
        icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &parameterized_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

/// A resistor-load NMOS stage: 1.8 V through `rval` (default 10k) to
/// drain `d`, gate biased at 0.6 V, source grounded.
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
    ProjectStore::create(
        &root,
        "saved-bsim-divider-demo",
        icstudio_project::ObjectId::new(0x3333_4444_5555_6666, 0x7777_8888_9999_aaaa),
    )
    .unwrap();
    let saved = SchematicStore::save(&root, 0, &bsim_divider()).unwrap();
    assert_eq!(saved.revision(), 1);
    root
}

const CORNERS_SAVE_ARGUMENTS: &str = "{\"name\":\"corners-setup\",\"spec\":{\"kind\":\"corners\",\
    \"spec\":{\"measure\":\"out\",\"values\":[\"1k\",\"2k\",\"3k\"],\"param\":\"rval\",\"schematic\":\"divider\"}}}";

#[test]
fn saved_corners_setup_lifecycle_runs_and_deletes() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Save reports the CLI save shape and stores the canonical document
    // (keys sorted recursively, regardless of the argument order above).
    let responses = serve(
        &server,
        &[tool_call(1, "experiment.save", CORNERS_SAVE_ARGUMENTS)],
    );
    let saved = structured(&responses[0]).clone();
    assert_eq!(
        saved.get("name").and_then(JsonValue::as_str),
        Some("corners-setup")
    );
    assert_eq!(
        saved.get("kind").and_then(JsonValue::as_str),
        Some("corners")
    );
    let stored_file = ExperimentStore::path(&root, "corners-setup").unwrap();
    let stored_text = std::fs::read_to_string(&stored_file).unwrap();
    assert_eq!(
        stored_text,
        "{\"kind\":\"corners\",\"spec\":{\"measure\":\"out\",\"param\":\"rval\",\
         \"schematic\":\"divider\",\"values\":[\"1k\",\"2k\",\"3k\"]}}"
    );

    // List shows the one setup, kind read from its stored document.
    let responses = serve(&server, &[tool_call(2, "experiment.list", "{}")]);
    let listed = structured(&responses[0]).clone();
    let experiments = listed
        .get("experiments")
        .and_then(JsonValue::as_array)
        .expect("experiments array");
    assert_eq!(experiments.len(), 1);
    assert_eq!(
        experiments[0].get("name").and_then(JsonValue::as_str),
        Some("corners-setup")
    );
    assert_eq!(
        experiments[0].get("kind").and_then(JsonValue::as_str),
        Some("corners")
    );

    // Show returns exactly the stored document.
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "experiment.show",
            "{\"name\":\"corners-setup\"}",
        )],
    );
    assert_eq!(structured(&responses[0]), &parse(&stored_text).unwrap());
    let shown_spec = structured(&responses[0])
        .get("spec")
        .expect("shown spec")
        .clone();
    assert_eq!(
        shown_spec.get("param").and_then(JsonValue::as_str),
        Some("rval")
    );
    assert_eq!(
        shown_spec.get("schematic").and_then(JsonValue::as_str),
        Some("divider")
    );

    // Run executes the corners handler on the stored spec: its structured
    // result equals the direct `experiment.corners` call on the same
    // arguments (parsed-JSON equality, number text included).
    let responses = serve(
        &server,
        &[
            tool_call(4, "experiment.run", "{\"name\":\"corners-setup\"}"),
            tool_call(
                5,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\",\"3k\"],\"measure\":\"out\"}",
            ),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    let corners = structured(&responses[0])
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array");
    let values: Vec<f64> = corners
        .iter()
        .map(|corner| {
            corner
                .get("value")
                .and_then(JsonValue::as_f64)
                .expect("corner value")
        })
        .collect();
    for (actual, expected) in values.iter().zip([0.5, 1.0 / 3.0, 0.25]) {
        assert!(
            (actual - expected).abs() < 1e-6,
            "corner {actual} vs {expected}"
        );
    }
    // Running persisted nothing beyond the setup itself, and the stored
    // schematic is untouched.
    assert_eq!(
        ExperimentStore::open(&root, "corners-setup").unwrap().kind,
        "corners"
    );
    assert_eq!(
        SchematicStore::open(&root, "divider").unwrap().revision(),
        1
    );

    // Deleting a missing setup is a named error; deleting the saved one
    // works, then list is empty and run reports it missing by name.
    let responses = serve(
        &server,
        &[tool_call(
            6,
            "experiment.delete",
            "{\"name\":\"missing-setup\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("unknown experiment 'missing-setup'"),
        "{}",
        error_message(&responses[0])
    );

    let responses = serve(
        &server,
        &[tool_call(
            7,
            "experiment.delete",
            "{\"name\":\"corners-setup\"}",
        )],
    );
    let deleted = structured(&responses[0]).clone();
    assert_eq!(
        deleted.get("name").and_then(JsonValue::as_str),
        Some("corners-setup")
    );
    assert_eq!(deleted.get("deleted"), Some(&JsonValue::Bool(true)));
    assert!(!stored_file.exists());

    let responses = serve(
        &server,
        &[
            tool_call(8, "experiment.list", "{}"),
            tool_call(9, "experiment.run", "{\"name\":\"corners-setup\"}"),
        ],
    );
    assert_eq!(
        structured(&responses[0])
            .get("experiments")
            .and_then(JsonValue::as_array)
            .map(|items| items.len()),
        Some(0)
    );
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(
        error_message(&responses[1]).contains("unknown experiment 'corners-setup'"),
        "{}",
        error_message(&responses[1])
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_montecarlo_run_canonicalizes_integer_spellings_like_the_cli() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // `42.0`/`4.0` spellings pass the shallow integer validation and are
    // preserved verbatim in the stored document, but run as 42/4 exactly
    // as the CLI argv synthesis canonicalizes them.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"mc-setup\",\"spec\":{\"kind\":\"montecarlo\",\"spec\":\
             {\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42.0,\"samples\":4.0,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}]}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_text =
        std::fs::read_to_string(ExperimentStore::path(&root, "mc-setup").unwrap()).unwrap();
    assert!(stored_text.contains("\"seed\":42.0"), "{stored_text}");
    assert!(stored_text.contains("\"samples\":4.0"), "{stored_text}");

    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"mc-setup\"}"),
            tool_call(
                3,
                "experiment.montecarlo",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":4,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}]}",
            ),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn duplicate_save_is_refused_create_only_and_leaves_the_file_unchanged() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(1, "experiment.save", CORNERS_SAVE_ARGUMENTS)],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_file = ExperimentStore::path(&root, "corners-setup").unwrap();
    let before = std::fs::read(&stored_file).unwrap();

    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.save",
            "{\"name\":\"corners-setup\",\"spec\":{\"kind\":\"corners\",\"spec\":\
             {\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"7k\"],\"measure\":\"out\"}}}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("experiment 'corners-setup' already exists"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(std::fs::read(&stored_file).unwrap(), before);
    assert_eq!(ExperimentStore::list(&root).unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corrupt_saved_files_fail_list_show_and_run_with_named_errors() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let directory = ExperimentStore::root(&root);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("corrupt.json"), "not json").unwrap();

    // A corrupt stored file fails the whole call with a named error,
    // never a silently skipped listing entry.
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.list", "{}"),
            tool_call(2, "experiment.show", "{\"name\":\"corrupt\"}"),
            tool_call(3, "experiment.run", "{\"name\":\"corrupt\"}"),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32001, "{response:?}");
        assert!(
            error_message(response).contains("invalid experiment 'corrupt'"),
            "{}",
            error_message(response)
        );
    }

    // An unknown stored kind is likewise a named corrupt-file error.
    std::fs::remove_file(directory.join("corrupt.json")).unwrap();
    std::fs::write(
        directory.join("bogus.json"),
        "{\"kind\":\"bogus\",\"spec\":{}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(4, "experiment.list", "{}"),
            tool_call(5, "experiment.run", "{\"name\":\"bogus\"}"),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32001, "{response:?}");
        assert!(error_message(response).contains("invalid experiment 'bogus'"));
        assert!(error_message(response).contains("unknown kind 'bogus'"));
    }

    // A shallow-invalid stored spec names the kind and the bare reason:
    // an invalid user spec (`-32602`, like `experiment.save` and the
    // direct tools refuse the same spec), not a corrupt file.
    std::fs::remove_file(directory.join("bogus.json")).unwrap();
    std::fs::write(
        directory.join("thin.json"),
        "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"divider\"}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(6, "experiment.run", "{\"name\":\"thin\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    let message = error_message(&responses[0]);
    assert!(message.contains("invalid experiment 'thin'"), "{message}");
    assert!(
        message.contains("invalid spec for kind 'corners': missing required field 'param'"),
        "{message}"
    );

    // Delete does not validate the document, so the corrupt setup can
    // still be removed by name.
    let responses = serve(
        &server,
        &[tool_call(7, "experiment.delete", "{\"name\":\"thin\"}")],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    assert_eq!(ExperimentStore::list(&root).unwrap(), Vec::new());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_saved_tools_require_an_active_project_after_argument_validation() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &[
            tool_call(1, "experiment.list", "{}"),
            tool_call(2, "experiment.show", "{\"name\":\"corners-setup\"}"),
            tool_call(3, "experiment.save", CORNERS_SAVE_ARGUMENTS),
            tool_call(4, "experiment.delete", "{\"name\":\"corners-setup\"}"),
            tool_call(5, "experiment.run", "{\"name\":\"corners-setup\"}"),
            // Argument validation precedes the active-project check, as
            // in the neighbouring experiment tools.
            tool_call(6, "experiment.show", "{}"),
            tool_call(7, "experiment.delete", "{\"name\":42}"),
            tool_call(8, "experiment.run", "{}"),
            tool_call(9, "experiment.save", "{}"),
            tool_call(
                10,
                "experiment.save",
                "{\"name\":\"x\",\"spec\":{\"kind\":\"bogus\",\"spec\":{}}}",
            ),
        ],
    );
    for response in &responses[..5] {
        assert_eq!(error_code(response), -32003, "{response:?}");
    }
    for response in &responses[5..] {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_save_rejects_bad_argument_shapes_and_stores_nothing() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let cases: &[(&str, i64, &str)] = &[
        // (arguments, expected code, expected message fragment)
        ("{}", -32602, "missing JSON string field 'name'"),
        (
            "{\"name\":42,\"spec\":{\"kind\":\"corners\",\"spec\":{}}}",
            -32602,
            "not a string",
        ),
        (
            "{\"name\":\"x\"}",
            -32602,
            "missing JSON object field 'spec'",
        ),
        (
            "{\"name\":\"x\",\"spec\":42}",
            -32602,
            "'spec' must be a JSON object",
        ),
        (
            "{\"name\":\"x\",\"spec\":{}}",
            -32602,
            "missing JSON string field 'kind'",
        ),
        (
            "{\"name\":\"x\",\"spec\":{\"kind\":\"corners\"}}",
            -32602,
            "missing JSON object field 'spec.spec'",
        ),
        (
            "{\"name\":\"x\",\"spec\":{\"kind\":\"bogus\",\"spec\":{}}}",
            -32602,
            "unknown experiment kind 'bogus'",
        ),
        (
            "{\"name\":\"x\",\"spec\":{\"kind\":\"corners\",\"spec\":{\"schematic\":\"divider\"}}}",
            -32602,
            "missing required field 'param'",
        ),
        (
            "{\"name\":\"x\",\"spec\":{\"kind\":\"montecarlo\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":\"42\",\"samples\":2,\"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}]}}}",
            -32602,
            "'seed' must be an unsigned 64-bit integer",
        ),
        (
            "{\"name\":\"x\",\"spec\":{\"kind\":\"corners\",\"spec\":{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1,k\"],\"measure\":\"out\"}}}",
            -32602,
            "must not contain ','",
        ),
        // A wrong-typed `persist` is refused by name at save on every
        // kind (the shared store validator), never stored-and-dropped.
        (
            "{\"name\":\"x\",\"spec\":{\"kind\":\"optimize\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000}],\"persist\":\"yes\"}}}",
            -32602,
            "'persist' must be a boolean",
        ),
        (
            "{\"name\":\"x\",\"spec\":{\"kind\":\"sensitivity\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\"],\"persist\":42}}}",
            -32602,
            "'persist' must be a boolean",
        ),
        (
            "{\"name\":\"x\",\"spec\":{\"kind\":\"yield\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\"spec\":{\"low\":0.25,\"high\":0.5},\"persist\":\"yes\"}}}",
            -32602,
            "'persist' must be a boolean",
        ),
        (
            "{\"name\":\"x\",\"spec\":{\"kind\":\"corners\",\"spec\":{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\",\"persist\":\"yes\"}}}",
            -32602,
            "'persist' must be a boolean",
        ),
        // A path-like name passes argument validation and is refused by
        // the store as a named execution failure, storing nothing.
        (
            "{\"name\":\"../evil\",\"spec\":{\"kind\":\"corners\",\"spec\":{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\"measure\":\"out\"}}}",
            -32001,
            "experiment name '../evil' contains unsupported characters",
        ),
    ];
    let requests: Vec<String> = cases
        .iter()
        .enumerate()
        .map(|(index, (arguments, _, _))| {
            tool_call(10 + index as u64, "experiment.save", arguments)
        })
        .collect();
    let responses = serve(&server, &requests);
    assert_eq!(responses.len(), cases.len());
    for ((_, code, needle), response) in cases.iter().zip(&responses) {
        assert_eq!(error_code(response), *code, "{response:?}");
        assert!(
            error_message(response).contains(needle),
            "{} (expected fragment {needle})",
            error_message(response)
        );
    }
    // Nothing from any rejected call was stored.
    let responses = serve(&server, &[tool_call(99, "experiment.list", "{}")]);
    assert_eq!(
        structured(&responses[0])
            .get("experiments")
            .and_then(JsonValue::as_array)
            .map(|items| items.len()),
        Some(0)
    );
    assert!(!root.join("evil.json").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_corners_persist_true_run_persists_like_the_direct_call() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"corners-persist\",\"spec\":{\"kind\":\"corners\",\"spec\":\
             {\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\",\"3k\"],\
             \"measure\":\"out\",\"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");

    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"corners-persist\"}"),
            tool_call(
                3,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\",\"3k\"],\"measure\":\"out\",\"persist\":true}",
            ),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    let persisted = structured(&responses[0])
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted.len(), 3);
    let mut run_ids: Vec<String> = persisted
        .iter()
        .map(|run| run.as_str().expect("persisted run id").to_string())
        .collect();
    run_ids.sort();
    let mut distinct = run_ids.clone();
    distinct.dedup();
    assert_eq!(distinct.len(), 3, "{run_ids:?}");
    let mut listed = ResultStore::list(&root.join(".icstudio/results")).unwrap();
    listed.sort();
    assert_eq!(listed, run_ids);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_montecarlo_persist_true_run_persists_like_the_direct_call() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"mc-persist\",\"spec\":{\"kind\":\"montecarlo\",\"spec\":\
             {\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
             \"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"mc-persist\"}"),
            tool_call(
                3,
                "experiment.montecarlo",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"persist\":true}",
            ),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    let persisted = structured(&responses[0])
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted.len(), 2);
    assert!(persisted.iter().all(|run| run.as_str().is_some()));
    assert_eq!(
        ResultStore::list(&root.join(".icstudio/results"))
            .unwrap()
            .len(),
        2
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_optimize_persist_true_run_persists_like_the_direct_call() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"optimize-persist\",\"spec\":{\"kind\":\"optimize\",\"spec\":\
             {\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.3333333333333333,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}],\
             \"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"optimize-persist\"}"),
            tool_call(
                3,
                "experiment.optimize",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.3333333333333333,\
                 \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000,\"start\":1000}],\
                 \"persist\":true}",
            ),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    assert!(structured(&responses[0]).get("persistError").is_none());
    let run_id = structured(&responses[0])
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun id")
        .to_string();
    assert!(!run_id.is_empty());
    // The stored run is readable and its `out` matches the target.
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .expect("persisted optimize run opens");
    assert_eq!(stored.manifest().run_id, run_id);
    let signal = stored.signals().get("out").expect("out signal");
    assert_eq!(signal.values.len(), 1);
    assert!(
        (signal.values[0] - 1.0 / 3.0).abs() < 1e-6,
        "persisted out {} vs target",
        signal.values[0]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_sensitivity_persist_true_run_persists_the_nominal_run() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"sensitivity-persist\",\"spec\":{\"kind\":\"sensitivity\",\"spec\":\
             {\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\",\"r2val\"],\
             \"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"sensitivity-persist\"}"),
            tool_call(
                3,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\",\"r2val\"],\"persist\":true}",
            ),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    assert!(structured(&responses[0]).get("persistError").is_none());
    let run_id = structured(&responses[0])
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persistedRun id")
        .to_string();
    assert!(!run_id.is_empty());
    // Only the nominal operating point was re-run persisted, so exactly
    // one run is stored and it reads back at the nominal output.
    let nominal = structured(&responses[0])
        .get("nominal")
        .and_then(JsonValue::as_f64)
        .expect("nominal output");
    let stored = ResultStore::open(&root.join(".icstudio/results").join(&run_id))
        .expect("persisted sensitivity run opens");
    assert_eq!(stored.manifest().run_id, run_id);
    let signal = stored.signals().get("out").expect("out signal");
    assert_eq!(signal.values.len(), 1);
    assert!(
        (signal.values[0] - nominal).abs() < 1e-9,
        "persisted out {} vs nominal {nominal}",
        signal.values[0]
    );
    assert_eq!(
        ResultStore::list(&root.join(".icstudio/results"))
            .unwrap()
            .len(),
        1
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_yield_persist_true_run_persists_like_the_direct_call() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"yield-persist\",\"spec\":{\"kind\":\"yield\",\"spec\":\
             {\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
             \"spec\":{\"low\":0.25,\"high\":0.5},\"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"yield-persist\"}"),
            tool_call(
                3,
                "experiment.yield",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"spec\":{\"low\":0.25,\"high\":0.5},\"persist\":true}",
            ),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    let persisted = structured(&responses[0])
        .get("persistedRuns")
        .and_then(JsonValue::as_array)
        .expect("persistedRuns array");
    assert_eq!(persisted.len(), 2);
    assert!(persisted.iter().all(|run| run.as_str().is_some()));
    assert_eq!(
        ResultStore::list(&root.join(".icstudio/results"))
            .unwrap()
            .len(),
        2
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_persist_false_run_matches_the_direct_call_without_persisted_runs() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"corners-no-persist\",\"spec\":{\"kind\":\"corners\",\"spec\":\
             {\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\",\"3k\"],\
             \"measure\":\"out\",\"persist\":false}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"corners-no-persist\"}"),
            tool_call(
                3,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\",\"3k\"],\"measure\":\"out\"}",
            ),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    assert!(structured(&responses[0]).get("persistedRuns").is_none());
    assert!(!root.join(".icstudio/results").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn stored_wrong_typed_persist_fails_run_as_a_named_invalid_spec() {
    // A hand-written stored file with a wrong-typed `persist` never reaches
    // run synthesis: the store's open-time shallow validation (the same
    // validator as save) reports it as an invalid spec, `-32602` naming
    // `'persist'` -- the same code the save tool and the direct handlers
    // give the same wrong-typed `persist`.
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let directory = ExperimentStore::root(&root);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("bad-persist.json"),
        "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"divider\",\"param\":\"rval\",\
         \"values\":[\"1k\"],\"measure\":\"out\",\"persist\":\"yes\"}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(1, "experiment.run", "{\"name\":\"bad-persist\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    let message = error_message(&responses[0]);
    assert!(
        message.contains("invalid experiment 'bad-persist'"),
        "{message}"
    );
    assert!(message.contains("'persist' must be a boolean"), "{message}");

    // The same open-first precedence holds for the kinds that gained
    // stored `persist` with this change: a hand-written optimize file
    // with a wrong-typed `persist` is a named invalid spec at open.
    std::fs::write(
        directory.join("bad-opt-persist.json"),
        "{\"kind\":\"optimize\",\"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\
         \"target\":0.5,\"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":3000}],\
         \"persist\":\"yes\"}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "experiment.run",
            "{\"name\":\"bad-opt-persist\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    let message = error_message(&responses[0]);
    assert!(
        message.contains("invalid experiment 'bad-opt-persist'"),
        "{message}"
    );
    assert!(message.contains("'persist' must be a boolean"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn experiment_saved_tools_advertise_the_neighbouring_annotations() {
    let root = unique_temp();
    let server = McpServer::new(root.clone(), None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\",\"params\":{}}".to_string()],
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
    let required = |tool: &JsonValue| -> Vec<String> {
        tool.get("inputSchema")
            .unwrap()
            .get("required")
            .and_then(|value| value.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };

    // list mirrors `technology.list` and show mirrors `technology.show`
    // exactly: read-only, so both stay out of the parity mutating
    // inventory.
    let list = find("experiment.list");
    assert_eq!(
        list.get("annotations"),
        find("technology.list").get("annotations")
    );
    assert_eq!(
        list.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(required(list), Vec::<String>::new());

    let show = find("experiment.show");
    assert_eq!(
        show.get("annotations"),
        find("technology.show").get("annotations")
    );
    assert_eq!(required(show), ["name"]);

    // save is create-only: it mirrors `technology.import` exactly
    // (not read-only, not destructive, not idempotent: a retry after a
    // successful save is refused as a clobber) and joins the parity
    // mutating inventory.
    let save = find("experiment.save");
    assert_eq!(
        save.get("annotations"),
        find("technology.import").get("annotations")
    );
    assert_eq!(
        save.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(required(save), ["name", "spec"]);
    let spec_schema = save
        .get("inputSchema")
        .unwrap()
        .get("properties")
        .unwrap()
        .get("spec")
        .expect("spec property");
    let kinds: Vec<&str> = spec_schema
        .get("properties")
        .unwrap()
        .get("kind")
        .unwrap()
        .get("enum")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(
        kinds,
        ["corners", "montecarlo", "optimize", "sensitivity", "yield"]
    );

    // delete removes state: it mirrors the destructive mutating tools
    // (`schematic.patch`) exactly and joins the parity mutating
    // inventory.
    let delete = find("experiment.delete");
    assert_eq!(
        delete.get("annotations"),
        find("schematic.patch").get("annotations")
    );
    assert_eq!(
        delete.get("annotations").unwrap().get("destructiveHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(required(delete), ["name"]);

    // run mirrors `experiment.corners` exactly: the dispatched
    // handler appends one history line per completed run, so it is
    // not read-only and joins the parity mutating inventory.
    let run = find("experiment.run");
    assert_eq!(
        run.get("annotations"),
        find("experiment.corners").get("annotations")
    );
    assert_eq!(
        run.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(required(run), ["name"]);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_corners_temperature_celsius_threads_through_the_run() {
    // Validator state at verification time: the store's shallow spec
    // validation preserves a numeric `temperatureCelsius` extra key in a
    // corners spec (a parallel `icstudio-project` change may validate
    // the field explicitly; a valid 125 passes either way), and
    // `experiment.run` synthesis passes it through to the dispatched
    // corners handler. The Level-1 corners values cannot show the
    // temperature, so threading is proven by persisted run identity:
    // the saved hot run's `persistedRuns` equal the direct hot call's
    // and differ from the absent-temperature call's.
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"hot-corners-setup\",\"spec\":{\"kind\":\"corners\",\
             \"spec\":{\"schematic\":\"divider\",\"param\":\"rval\",\
             \"values\":[\"1k\",\"2k\"],\"measure\":\"out\",\
             \"temperatureCelsius\":125,\"persist\":true}}}",
        )],
    );
    let saved = structured(&responses[0]).clone();
    assert_eq!(
        saved.get("name").and_then(JsonValue::as_str),
        Some("hot-corners-setup")
    );
    // The stored canonical document carries the temperature verbatim.
    let stored_text =
        std::fs::read_to_string(ExperimentStore::path(&root, "hot-corners-setup").unwrap())
            .unwrap();
    assert!(
        stored_text.contains("\"temperatureCelsius\":125"),
        "stored document: {stored_text}"
    );

    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"hot-corners-setup\"}"),
            tool_call(
                3,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\"],\"measure\":\"out\",\
                 \"temperatureCelsius\":125,\"persist\":true}",
            ),
            tool_call(
                4,
                "experiment.corners",
                "{\"schematic\":\"divider\",\"param\":\"rval\",\
                 \"values\":[\"1k\",\"2k\"],\"measure\":\"out\",\"persist\":true}",
            ),
        ],
    );
    let saved_run = structured(&responses[0]).clone();
    let direct_hot = structured(&responses[1]).clone();
    let direct_absent = structured(&responses[2]).clone();
    // Same structured result as the direct hot call, persisted runs
    // included; the absent-temperature call's runs differ.
    assert_eq!(saved_run, direct_hot);
    assert_eq!(
        saved_run.get("persistedRuns"),
        direct_hot.get("persistedRuns")
    );
    assert_ne!(
        saved_run.get("persistedRuns"),
        direct_absent.get("persistedRuns"),
        "saved temperatureCelsius must reach the dispatched measure runs"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_montecarlo_temperature_celsius_threads_through_the_run() {
    // As for corners (see `saved_corners_temperature_celsius_threads_through_the_run`):
    // a valid 125 passes the store's shallow validation either way, and
    // synthesis passes it through; threading is proven by persisted run
    // identity (Level-1 measured values are temperature-invariant).
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"hot-mc-setup\",\"spec\":{\"kind\":\"montecarlo\",\
             \"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
             \"temperatureCelsius\":125,\"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_text =
        std::fs::read_to_string(ExperimentStore::path(&root, "hot-mc-setup").unwrap()).unwrap();
    assert!(
        stored_text.contains("\"temperatureCelsius\":125"),
        "stored document: {stored_text}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"hot-mc-setup\"}"),
            tool_call(
                3,
                "experiment.montecarlo",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"temperatureCelsius\":125,\"persist\":true}",
            ),
            tool_call(
                4,
                "experiment.montecarlo",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"persist\":true}",
            ),
        ],
    );
    let saved_run = structured(&responses[0]).clone();
    let direct_hot = structured(&responses[1]).clone();
    let direct_absent = structured(&responses[2]).clone();
    assert_eq!(saved_run, direct_hot);
    assert_ne!(
        saved_run.get("persistedRuns"),
        direct_absent.get("persistedRuns"),
        "saved temperatureCelsius must reach the dispatched measure runs"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_yield_temperature_celsius_threads_through_the_run() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"hot-yield-setup\",\"spec\":{\"kind\":\"yield\",\
             \"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
             \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
             \"spec\":{\"low\":0.25,\"high\":0.5},\"temperatureCelsius\":125,\"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_text =
        std::fs::read_to_string(ExperimentStore::path(&root, "hot-yield-setup").unwrap()).unwrap();
    assert!(
        stored_text.contains("\"temperatureCelsius\":125"),
        "stored document: {stored_text}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"hot-yield-setup\"}"),
            tool_call(
                3,
                "experiment.yield",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"spec\":{\"low\":0.25,\"high\":0.5},\"temperatureCelsius\":125,\"persist\":true}",
            ),
            tool_call(
                4,
                "experiment.yield",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\
                 \"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\
                 \"spec\":{\"low\":0.25,\"high\":0.5},\"persist\":true}",
            ),
        ],
    );
    let saved_run = structured(&responses[0]).clone();
    let direct_hot = structured(&responses[1]).clone();
    let direct_absent = structured(&responses[2]).clone();
    assert_eq!(saved_run, direct_hot);
    assert_ne!(
        saved_run.get("persistedRuns"),
        direct_absent.get("persistedRuns"),
        "saved temperatureCelsius must reach the dispatched measure runs"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_optimize_temperature_celsius_threads_through_the_run() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"hot-optimize-setup\",\"spec\":{\"kind\":\"optimize\",\
             \"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
             \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000}],\
             \"temperatureCelsius\":125,\"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_text =
        std::fs::read_to_string(ExperimentStore::path(&root, "hot-optimize-setup").unwrap())
            .unwrap();
    assert!(
        stored_text.contains("\"temperatureCelsius\":125"),
        "stored document: {stored_text}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"hot-optimize-setup\"}"),
            tool_call(
                3,
                "experiment.optimize",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
                 \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000}],\
                 \"temperatureCelsius\":125,\"persist\":true}",
            ),
            tool_call(
                4,
                "experiment.optimize",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\
                 \"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000}],\
                 \"persist\":true}",
            ),
        ],
    );
    let saved_run = structured(&responses[0]).clone();
    let direct_hot = structured(&responses[1]).clone();
    let direct_absent = structured(&responses[2]).clone();
    assert_eq!(saved_run, direct_hot);
    assert_ne!(
        saved_run.get("persistedRun"),
        direct_absent.get("persistedRun"),
        "saved temperatureCelsius must reach the dispatched measure runs"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_sensitivity_temperature_celsius_threads_through_the_run() {
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"hot-sensitivity-setup\",\"spec\":{\"kind\":\"sensitivity\",\
             \"spec\":{\"schematic\":\"divider\",\"measure\":\"out\",\
             \"parameters\":[\"rval\",\"r2val\"],\"temperatureCelsius\":125,\"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_text =
        std::fs::read_to_string(ExperimentStore::path(&root, "hot-sensitivity-setup").unwrap())
            .unwrap();
    assert!(
        stored_text.contains("\"temperatureCelsius\":125"),
        "stored document: {stored_text}"
    );
    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"hot-sensitivity-setup\"}"),
            tool_call(
                3,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\",\"r2val\"],\"temperatureCelsius\":125,\"persist\":true}",
            ),
            tool_call(
                4,
                "experiment.sensitivity",
                "{\"schematic\":\"divider\",\"measure\":\"out\",\
                 \"parameters\":[\"rval\",\"r2val\"],\"persist\":true}",
            ),
        ],
    );
    let saved_run = structured(&responses[0]).clone();
    let direct_hot = structured(&responses[1]).clone();
    let direct_absent = structured(&responses[2]).clone();
    assert_eq!(saved_run, direct_hot);
    assert_ne!(
        saved_run.get("persistedRun"),
        direct_absent.get("persistedRun"),
        "saved temperatureCelsius must reach the dispatched measure runs"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_corners_model_package_bsim4_threads_through_the_run_with_persist() {
    // A saved `modelPackage:"open_demo_bsim4"` spec (with the
    // `persist:true` combo) runs exactly like the direct BSIM4 call,
    // persisted runs included; the Level-1 direct call differs in
    // both measured value (electrically real on the NMOS fixture)
    // and persisted run identity. Robust to the store validator
    // surface: a valid `open_demo_bsim4` passes save validation
    // whether the field is validated explicitly or preserved as a
    // known extra key.
    let root = bsim_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"bsim-corners-setup\",\"spec\":{\"kind\":\"corners\",\
             \"spec\":{\"schematic\":\"bsimnmos\",\"param\":\"rval\",\
             \"values\":[\"10k\"],\"measure\":\"d\",\
             \"modelPackage\":\"open_demo_bsim4\",\"persist\":true}}}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_text =
        std::fs::read_to_string(ExperimentStore::path(&root, "bsim-corners-setup").unwrap())
            .unwrap();
    assert!(
        stored_text.contains("\"modelPackage\":\"open_demo_bsim4\""),
        "stored document: {stored_text}"
    );

    let responses = serve(
        &server,
        &[
            tool_call(2, "experiment.run", "{\"name\":\"bsim-corners-setup\"}"),
            tool_call(
                3,
                "experiment.corners",
                "{\"schematic\":\"bsimnmos\",\"param\":\"rval\",\
                 \"values\":[\"10k\"],\"measure\":\"d\",\
                 \"modelPackage\":\"open_demo_bsim4\",\"persist\":true}",
            ),
            tool_call(
                4,
                "experiment.corners",
                "{\"schematic\":\"bsimnmos\",\"param\":\"rval\",\
                 \"values\":[\"10k\"],\"measure\":\"d\",\"persist\":true}",
            ),
        ],
    );
    let saved_run = structured(&responses[0]).clone();
    let direct_bsim4 = structured(&responses[1]).clone();
    let direct_level1 = structured(&responses[2]).clone();
    assert_eq!(saved_run, direct_bsim4);
    assert_eq!(
        saved_run.get("persistedRuns"),
        direct_bsim4.get("persistedRuns")
    );
    assert_ne!(
        saved_run.get("persistedRuns"),
        direct_level1.get("persistedRuns"),
        "saved modelPackage must reach the dispatched measure runs"
    );
    let saved_value = saved_run
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array")[0]
        .get("value")
        .and_then(JsonValue::as_f64)
        .expect("saved corner value");
    let level1_value = direct_level1
        .get("corners")
        .and_then(JsonValue::as_array)
        .expect("corners array")[0]
        .get("value")
        .and_then(JsonValue::as_f64)
        .expect("Level-1 corner value");
    assert_ne!(saved_value, level1_value);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_model_package_threads_through_every_kind_with_persist() {
    // On the resistor divider the measured values are
    // package-invariant, so threading is proven by persisted run
    // identity, exactly as for saved `temperatureCelsius`: each
    // kind's saved BSIM4 run equals the direct BSIM4 call (persisted
    // runs included) and differs from the direct Level-1 call.
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // (kind, direct arguments carrying modelPackage + persist,
    // persisted-result field).
    let cases: &[(&str, &str, &str)] = &[
        (
            "corners",
            "{\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\",\"2k\"],\"measure\":\"out\",\"modelPackage\":\"open_demo_bsim4\",\"persist\":true}",
            "persistedRuns",
        ),
        (
            "montecarlo",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\"modelPackage\":\"open_demo_bsim4\",\"persist\":true}",
            "persistedRuns",
        ),
        (
            "optimize",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"target\":0.5,\"parameters\":[{\"name\":\"rval\",\"low\":500,\"high\":2000,\"start\":1000}],\"modelPackage\":\"open_demo_bsim4\",\"persist\":true}",
            "persistedRun",
        ),
        (
            "sensitivity",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"parameters\":[\"rval\",\"r2val\"],\"modelPackage\":\"open_demo_bsim4\",\"persist\":true}",
            "persistedRun",
        ),
        (
            "yield",
            "{\"schematic\":\"divider\",\"measure\":\"out\",\"seed\":42,\"samples\":2,\"variations\":[{\"parameter\":\"rval\",\"uniform\":{\"low\":1000,\"high\":3000}}],\"spec\":{\"low\":0.25,\"high\":0.5},\"modelPackage\":\"open_demo_bsim4\",\"persist\":true}",
            "persistedRuns",
        ),
    ];
    let mut id = 10u64;
    for (kind, direct_arguments, persisted_field) in cases {
        let setup = format!("mp-{kind}-setup");
        let save_arguments = format!(
            "{{\"name\":\"{setup}\",\"spec\":{{\"kind\":\"{kind}\",\"spec\":{direct_arguments}}}}}"
        );
        let responses = serve(
            &server,
            &[tool_call(id, "experiment.save", &save_arguments)],
        );
        id += 1;
        assert!(
            responses[0].get("result").is_some(),
            "{kind} save: {responses:?}"
        );
        let stored_text =
            std::fs::read_to_string(ExperimentStore::path(&root, &setup).unwrap()).unwrap();
        assert!(
            stored_text.contains("\"modelPackage\":\"open_demo_bsim4\""),
            "{kind} stored document: {stored_text}"
        );
        let level1_arguments = direct_arguments.replace("open_demo_bsim4", "open_demo_level1");
        let responses = serve(
            &server,
            &[
                tool_call(id, "experiment.run", &format!("{{\"name\":\"{setup}\"}}")),
                tool_call(id + 1, &format!("experiment.{kind}"), direct_arguments),
                tool_call(id + 2, &format!("experiment.{kind}"), &level1_arguments),
            ],
        );
        id += 3;
        let saved_run = structured(&responses[0]).clone();
        let direct_bsim4 = structured(&responses[1]).clone();
        let direct_level1 = structured(&responses[2]).clone();
        assert_eq!(saved_run, direct_bsim4, "{kind}");
        assert_ne!(
            saved_run.get(persisted_field),
            direct_level1.get(persisted_field),
            "{kind} saved modelPackage must reach the dispatched measure runs"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn saved_bad_model_package_is_named_at_save_or_open() {
    // Robust to either surface: the store validator may refuse a bad
    // stored `modelPackage` at save (`-32602` from `experiment.save`)
    // or at open/synthesis on run (`-32001` corrupt spec, or the
    // dispatched handler's `-32602`); every surface must name
    // `modelPackage` (or the unknown-package wording) and store/run
    // nothing.
    let root = parameterized_divider_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let names_model_package = |message: &str| {
        message.contains("modelPackage") || message.contains("unknown model package")
    };

    // Wrong-typed at save.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "experiment.save",
            "{\"name\":\"bad-mp-type\",\"spec\":{\"kind\":\"corners\",\"spec\":\
             {\"schematic\":\"divider\",\"param\":\"rval\",\"values\":[\"1k\"],\
             \"measure\":\"out\",\"modelPackage\":42}}}",
        )],
    );
    if responses[0].get("error").is_some() {
        assert!(
            matches!(error_code(&responses[0]), -32602 | -32001),
            "{responses:?}"
        );
        assert!(
            names_model_package(error_message(&responses[0])),
            "{}",
            error_message(&responses[0])
        );
        assert!(
            !ExperimentStore::path(&root, "bad-mp-type")
                .unwrap()
                .exists()
        );
    } else {
        // Save accepted it as an extra key: the run must refuse it.
        let responses = serve(
            &server,
            &[tool_call(2, "experiment.run", "{\"name\":\"bad-mp-type\"}")],
        );
        assert!(
            matches!(error_code(&responses[0]), -32602 | -32001),
            "{responses:?}"
        );
        assert!(
            names_model_package(error_message(&responses[0])),
            "{}",
            error_message(&responses[0])
        );
    }

    // Unknown name in a hand-written stored file: refused at open /
    // synthesis / dispatch, naming the package problem either way.
    let directory = ExperimentStore::root(&root);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("bad-mp-name.json"),
        "{\"kind\":\"corners\",\"spec\":{\"schematic\":\"divider\",\"param\":\"rval\",\
         \"values\":[\"1k\"],\"measure\":\"out\",\"modelPackage\":\"acme\"}}",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(3, "experiment.run", "{\"name\":\"bad-mp-name\"}")],
    );
    assert!(
        matches!(error_code(&responses[0]), -32602 | -32001),
        "{responses:?}"
    );
    let message = error_message(&responses[0]);
    assert!(names_model_package(message), "{message}");
    assert!(message.contains("acme"), "{message}");
    let _ = std::fs::remove_dir_all(root);
}
