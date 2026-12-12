//! `symbol.generate` MCP surface: generate a symbol artifact from a stored
//! schematic's ports through `icstudio_schematic::generate_symbol` and
//! `SymbolStore`, mirroring the CLI `symbol generate` semantics (artifact
//! only, no view link), with the documented refuse / overwrite /
//! expected-revision matrix and error codes.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{ObjectId, ProjectStore};
use icstudio_schematic::{PinDirection, Schematic, SchematicStore, SymbolStore, generate_symbol};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-symbol-generate-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// An active project root under a fresh temporary directory.
fn symbol_project() -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "symbol-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    root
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

/// Stored schematic fixture: `in` (input), `out` (output), and `io` with no
/// direction record (effective `bidirectional`).
fn amp(name: &str) -> Schematic {
    Schematic::new(name)
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("io")
        .unwrap()
        .with_port_direction("in", PinDirection::Input)
        .unwrap()
        .with_port_direction("out", PinDirection::Output)
        .unwrap()
}

fn symbol_path(root: &Path, name: &str) -> PathBuf {
    root.join(".icstudio")
        .join("symbols")
        .join(format!("{name}.icsym"))
}

fn server_for(root: &Path) -> McpServer {
    McpServer::new(root.to_path_buf(), Some(root.to_path_buf()))
}

#[test]
fn generate_creates_the_symbol_artifact_at_revision_1() {
    let root = symbol_project();
    let schematic = amp("amp");
    SchematicStore::save(&root, 0, &schematic).unwrap();
    let server = server_for(&root);

    let responses = serve(
        &server,
        &[tool_call(1, "symbol.generate", "{\"schematic\":\"amp\"}")],
    );
    let generated = structured(&responses[0]).clone();
    assert_eq!(
        generated.get("name").and_then(JsonValue::as_str),
        Some("amp")
    );
    assert_eq!(
        generated.get("revision").and_then(JsonValue::as_i64),
        Some(1)
    );
    let pins = generated
        .get("pins")
        .and_then(JsonValue::as_array)
        .expect("pins array");
    let pin_shapes: Vec<(Option<&str>, Option<&str>)> = pins
        .iter()
        .map(|pin| {
            (
                pin.get("name").and_then(JsonValue::as_str),
                pin.get("direction").and_then(JsonValue::as_str),
            )
        })
        .collect();
    assert_eq!(
        pin_shapes,
        [
            (Some("in"), Some("input")),
            (Some("out"), Some("output")),
            (Some("io"), Some("bidirectional")),
        ]
    );

    // The artifact exists on disk and decodes to exactly the core output
    // stored at revision 1.
    let path = symbol_path(&root, "amp");
    assert!(path.is_file(), "symbol artifact written at {path:?}");
    let stored = SymbolStore::open(&root, "amp").unwrap();
    let core = generate_symbol(&schematic).unwrap().with_revision(1);
    assert_eq!(stored, core);
    assert_eq!(stored.revision(), 1);

    // The stored schematic is unchanged (artifact only).
    assert_eq!(SchematicStore::open(&root, "amp").unwrap().revision(), 1);
}

#[test]
fn generate_refuses_an_existing_symbol_and_leaves_its_bytes_unchanged() {
    let root = symbol_project();
    SchematicStore::save(&root, 0, &amp("amp")).unwrap();
    let server = server_for(&root);
    let responses = serve(
        &server,
        &[tool_call(1, "symbol.generate", "{\"schematic\":\"amp\"}")],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let path = symbol_path(&root, "amp");
    let before = std::fs::read(&path).unwrap();

    for arguments in [
        "{\"schematic\":\"amp\"}",
        "{\"schematic\":\"amp\",\"overwrite\":false}",
        // The already-exists refusal precedes any revision check.
        "{\"schematic\":\"amp\",\"expectedRevision\":1}",
    ] {
        let responses = serve(&server, &[tool_call(2, "symbol.generate", arguments)]);
        assert_eq!(error_code(&responses[0]), -32001, "{arguments}");
        assert_eq!(
            error_message(&responses[0]),
            "symbol 'amp' already exists",
            "{arguments}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before, "{arguments}");
    }
    assert_eq!(SymbolStore::open(&root, "amp").unwrap().revision(), 1);
}

#[test]
fn overwrite_uses_the_store_revision_matrix() {
    let root = symbol_project();
    SchematicStore::save(&root, 0, &amp("amp")).unwrap();
    let server = server_for(&root);
    let path = symbol_path(&root, "amp");

    // Create at revision 1.
    let responses = serve(
        &server,
        &[tool_call(1, "symbol.generate", "{\"schematic\":\"amp\"}")],
    );
    assert_eq!(
        structured(&responses[0])
            .get("revision")
            .and_then(JsonValue::as_i64),
        Some(1)
    );
    let created = std::fs::read(&path).unwrap();

    // Stale expectedRevision with overwrite:true is the store's conflict
    // wording verbatim, and writes nothing.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "symbol.generate",
            "{\"schematic\":\"amp\",\"overwrite\":true,\"expectedRevision\":99}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert_eq!(
        error_message(&responses[0]),
        "revision conflict: expected 99, current 1"
    );
    assert_eq!(std::fs::read(&path).unwrap(), created);

    // Provided 0 against an existing symbol takes the same store conflict
    // path (expected 0, current 1).
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "symbol.generate",
            "{\"schematic\":\"amp\",\"overwrite\":true,\"expectedRevision\":0}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert_eq!(
        error_message(&responses[0]),
        "revision conflict: expected 0, current 1"
    );
    assert_eq!(std::fs::read(&path).unwrap(), created);

    // Overwrite with the expected revision omitted reads the current
    // revision and stores at current + 1.
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "symbol.generate",
            "{\"schematic\":\"amp\",\"overwrite\":true}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("revision")
            .and_then(JsonValue::as_i64),
        Some(2)
    );
    assert_eq!(SymbolStore::open(&root, "amp").unwrap().revision(), 2);

    // Overwrite with the correct expectedRevision stores at expected + 1.
    let responses = serve(
        &server,
        &[tool_call(
            5,
            "symbol.generate",
            "{\"schematic\":\"amp\",\"overwrite\":true,\"expectedRevision\":2}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("revision")
            .and_then(JsonValue::as_i64),
        Some(3)
    );
    assert_eq!(SymbolStore::open(&root, "amp").unwrap().revision(), 3);
}

#[test]
fn new_symbol_expected_revision_must_be_absent_or_zero() {
    let root = symbol_project();
    SchematicStore::save(&root, 0, &amp("amp")).unwrap();
    SchematicStore::save(&root, 0, &amp("amp2")).unwrap();
    let server = server_for(&root);

    // Explicit 0 creates at revision 1, exactly like an omitted value.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "symbol.generate",
            "{\"schematic\":\"amp\",\"expectedRevision\":0}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("revision")
            .and_then(JsonValue::as_i64),
        Some(1)
    );

    // Any other value conflicts against the absent revision 0 through the
    // store, and writes no artifact.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "symbol.generate",
            "{\"schematic\":\"amp2\",\"expectedRevision\":5}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert_eq!(
        error_message(&responses[0]),
        "revision conflict: expected 5, current 0"
    );
    assert!(!symbol_path(&root, "amp2").exists());
}

#[test]
fn zero_port_and_unknown_schematics_are_named_execution_errors() {
    let root = symbol_project();
    SchematicStore::save(&root, 0, &Schematic::new("empty").unwrap()).unwrap();
    let server = server_for(&root);

    // Zero ports: the generate_symbol refusal verbatim, nothing written.
    let responses = serve(
        &server,
        &[tool_call(1, "symbol.generate", "{\"schematic\":\"empty\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert_eq!(
        error_message(&responses[0]),
        "schematic 'empty' has no ports"
    );
    assert!(!symbol_path(&root, "empty").exists());

    // Unknown schematic: the schematic store wording verbatim (its OS
    // suffix is platform text, so only the stable prefix is asserted).
    let responses = serve(
        &server,
        &[tool_call(2, "symbol.generate", "{\"schematic\":\"nope\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).starts_with("cannot read schematic 'nope':"),
        "{}",
        error_message(&responses[0])
    );
}

#[test]
fn bad_arguments_are_rejected_before_the_active_project_check() {
    let root = unique_temp();
    let unconfigured = McpServer::new(root.clone(), None);
    for arguments in [
        "{}",
        "{\"schematic\":42}",
        "{\"schematic\":null}",
        "{\"schematic\":\"amp\",\"overwrite\":1}",
        "{\"schematic\":\"amp\",\"overwrite\":\"yes\"}",
        "{\"schematic\":\"amp\",\"expectedRevision\":-1}",
        "{\"schematic\":\"amp\",\"expectedRevision\":1.5}",
        "{\"schematic\":\"amp\",\"expectedRevision\":\"1\"}",
        "{\"schematic\":\"amp\",\"expectedRevision\":null}",
        "{\"schematic\":\"amp\",\"expectedRevision\":true}",
    ] {
        let responses = serve(&unconfigured, &[tool_call(1, "symbol.generate", arguments)]);
        assert_eq!(error_code(&responses[0]), -32602, "{arguments}");
    }

    // Well-formed arguments without an active project are -32003.
    let responses = serve(
        &unconfigured,
        &[tool_call(
            2,
            "symbol.generate",
            "{\"schematic\":\"amp\",\"overwrite\":true,\"expectedRevision\":0}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(
        error_message(&responses[0]),
        "ICSTUDIO_ACTIVE_PROJECT is not configured"
    );
}

#[test]
fn tools_list_advertises_symbol_generate_as_mutating_after_schematic_export() {
    let server = McpServer::new(unique_temp(), None);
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
    assert_eq!(tools.len(), 77);
    let mutating: Vec<&str> = tools
        .iter()
        .filter(|tool| {
            tool.get("annotations")
                .and_then(|annotations| annotations.get("readOnlyHint"))
                == Some(&JsonValue::Bool(false))
        })
        .filter_map(|tool| tool.get("name"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(mutating.len(), 32);
    assert!(mutating.contains(&"symbol.generate"));

    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool.get("name"))
        .filter_map(JsonValue::as_str)
        .collect();
    let position = names
        .iter()
        .position(|name| *name == "symbol.generate")
        .expect("symbol.generate listed");
    assert_eq!(names[position - 1], "schematic.export");

    // The exact mutating annotation tuple of `technology.import`.
    let tool = tools[position].clone();
    let annotations = tool.get("annotations").unwrap();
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
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("openWorldHint"),
        Some(&JsonValue::Bool(false))
    );
    let required: Vec<&str> = tool
        .get("inputSchema")
        .unwrap()
        .get("required")
        .and_then(JsonValue::as_array)
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["schematic"]);
}
