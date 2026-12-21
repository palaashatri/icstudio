//! `pdk.importSymbols` MCP surface: import generated device symbols for
//! a PDK pack's devices into the active project's symbol store through
//! `icstudio_schematic::import_device_symbols`, with the both-or-neither
//! `pdkRegistry`/`pack` pairing, the unqualified `sky130_style` scaffold
//! fallback, registry errors verbatim, and conflict aborts that write
//! nothing.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_pdk::{DevicePackage, PdkPack};
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{ObjectId, ProjectStore};
use icstudio_schematic::{SymbolShape, SymbolStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-pdk-import-symbols-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// An active project root under a fresh temporary directory.
fn pdk_project() -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "pdk-demo",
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

fn string_array(value: &JsonValue, key: &str) -> Vec<String> {
    value
        .get(key)
        .unwrap_or_else(|| panic!("{key} field: {value:?}"))
        .as_array()
        .unwrap_or_else(|| panic!("{key} array: {value:?}"))
        .iter()
        .filter_map(JsonValue::as_str)
        .map(str::to_string)
        .collect()
}

fn symbol_path(root: &Path, name: &str) -> PathBuf {
    root.join(".icstudio")
        .join("symbols")
        .join(format!("{name}.icsym"))
}

fn server_for(root: &Path) -> McpServer {
    McpServer::new(root.to_path_buf(), Some(root.to_path_buf()))
}

/// The scaffold pack's device names in pack (sorted) order.
fn scaffold_device_names() -> Vec<String> {
    DevicePackage::sky130_style()
        .devices()
        .keys()
        .cloned()
        .collect()
}

#[test]
fn scaffold_fallback_imports_all_devices_at_revision_1() {
    let root = pdk_project();
    let server = server_for(&root);
    let expected = scaffold_device_names();
    assert_eq!(expected, ["cap", "diode", "nmos", "pmos", "res"]);

    let responses = serve(&server, &[tool_call(1, "pdk.importSymbols", "{}")]);
    let result = structured(&responses[0]).clone();
    assert_eq!(string_array(&result, "imported"), expected);
    assert_eq!(string_array(&result, "skipped"), Vec::<String>::new());

    for name in &expected {
        let path = symbol_path(&root, name);
        assert!(path.is_file(), "symbol artifact written at {path:?}");
        assert_eq!(SymbolStore::open(&root, name).unwrap().revision(), 1);
    }
    assert_eq!(SymbolStore::list(&root).unwrap(), expected);
}

#[test]
fn reimport_of_identical_devices_skips_all_and_leaves_bytes_unchanged() {
    let root = pdk_project();
    let server = server_for(&root);
    let expected = scaffold_device_names();

    let responses = serve(&server, &[tool_call(1, "pdk.importSymbols", "{}")]);
    assert_eq!(
        string_array(structured(&responses[0]), "imported"),
        expected
    );
    let bytes_before: Vec<(String, Vec<u8>)> = expected
        .iter()
        .map(|name| {
            (
                name.clone(),
                std::fs::read(symbol_path(&root, name)).unwrap(),
            )
        })
        .collect();

    let responses = serve(&server, &[tool_call(2, "pdk.importSymbols", "{}")]);
    let result = structured(&responses[0]).clone();
    assert_eq!(string_array(&result, "imported"), Vec::<String>::new());
    assert_eq!(string_array(&result, "skipped"), expected);

    for (name, bytes) in &bytes_before {
        assert_eq!(
            std::fs::read(symbol_path(&root, name)).unwrap(),
            *bytes,
            "{name} bytes unchanged"
        );
        assert_eq!(SymbolStore::open(&root, name).unwrap().revision(), 1);
    }
}

#[test]
fn registry_pack_imports_and_unknown_pack_or_missing_registry_writes_nothing() {
    let root = pdk_project();
    let pack = PdkPack::from_device_package(&DevicePackage::sky130_style()).unwrap();
    PdkPack::save(&root.join("pdk-registry").join("sky130_style"), &pack).unwrap();
    let server = server_for(&root);
    let expected = scaffold_device_names();

    // Unknown pack: the registry's named error verbatim, nothing written.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "pdk.importSymbols",
            "{\"pdkRegistry\":\"pdk-registry\",\"pack\":\"nope\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert_eq!(
        error_message(&responses[0]),
        "PDK pack 'nope' is not registered"
    );
    assert_eq!(SymbolStore::list(&root).unwrap(), Vec::<String>::new());

    // Missing registry directory: the discover error verbatim (its OS
    // suffix is platform text, so only the stable prefix is asserted),
    // and still nothing written.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "pdk.importSymbols",
            "{\"pdkRegistry\":\"no-such-registry\",\"pack\":\"sky130_style\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).starts_with("cannot read PDK pack registry directory '"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[0]).contains("no-such-registry"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(SymbolStore::list(&root).unwrap(), Vec::<String>::new());

    // The registered pack imports exactly like the scaffold fallback.
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "pdk.importSymbols",
            "{\"pdkRegistry\":\"pdk-registry\",\"pack\":\"sky130_style\"}",
        )],
    );
    let result = structured(&responses[0]).clone();
    assert_eq!(string_array(&result, "imported"), expected);
    assert_eq!(string_array(&result, "skipped"), Vec::<String>::new());
    for name in &expected {
        assert!(symbol_path(&root, name).is_file(), "{name}");
        assert_eq!(SymbolStore::open(&root, name).unwrap().revision(), 1);
    }
}

#[test]
fn hand_modified_conflict_aborts_and_writes_nothing_new() {
    let root = pdk_project();
    let server = server_for(&root);
    let responses = serve(&server, &[tool_call(1, "pdk.importSymbols", "{}")]);
    assert!(responses[0].get("result").is_some(), "{responses:?}");

    // Hand-modify the stored nmos symbol (same name, an extra text
    // shape, saved at the current revision so the store holds rev2
    // content generation does not reproduce), mirroring the core
    // import's conflict fixture.
    let opened = SymbolStore::open(&root, "nmos").unwrap();
    let modified = opened
        .clone()
        .with_shape(SymbolShape::Text {
            position: (0, 0),
            text: "hand edited".to_string(),
        })
        .unwrap();
    let saved = SymbolStore::save(&root, opened.revision(), &modified).unwrap();
    assert_eq!(saved.revision(), 2);
    let modified_bytes = std::fs::read(symbol_path(&root, "nmos")).unwrap();

    // Remove cap so it is a brand-new device for the next import: a
    // sequential import would write it before discovering the conflict.
    std::fs::remove_file(symbol_path(&root, "cap")).unwrap();

    let responses = serve(&server, &[tool_call(2, "pdk.importSymbols", "{}")]);
    assert_eq!(error_code(&responses[0]), -32001);
    assert_eq!(
        error_message(&responses[0]),
        "device symbols conflict with existing symbols in store: nmos"
    );
    assert!(
        !symbol_path(&root, "cap").exists(),
        "new device must not be written on conflict"
    );
    assert_eq!(
        std::fs::read(symbol_path(&root, "nmos")).unwrap(),
        modified_bytes,
        "conflicting stored symbol untouched"
    );
    assert_eq!(SymbolStore::open(&root, "nmos").unwrap().revision(), 2);
}

#[test]
fn bad_arguments_are_rejected_before_the_active_project_check() {
    let root = unique_temp();
    let unconfigured = McpServer::new(root.clone(), None);
    for arguments in [
        "{\"pack\":\"sky130_style\"}",
        "{\"pdkRegistry\":\"pdk-registry\"}",
        "{\"pdkRegistry\":42,\"pack\":\"sky130_style\"}",
        "{\"pdkRegistry\":\"pdk-registry\",\"pack\":42}",
        "{\"pdkRegistry\":null,\"pack\":\"sky130_style\"}",
        "{\"pdkRegistry\":\"pdk-registry\",\"pack\":null}",
        "{\"pdkRegistry\":true,\"pack\":\"sky130_style\"}",
        "{\"pdkRegistry\":\"pdk-registry\",\"pack\":[]}",
        "{\"pdkRegistry\":\"\",\"pack\":\"sky130_style\"}",
        "{\"pdkRegistry\":\"pdk-registry\",\"pack\":\"\"}",
        "{\"pdkRegistry\":\"../outside\",\"pack\":\"sky130_style\"}",
        "{\"pdkRegistry\":\"pdk/../../outside\",\"pack\":\"sky130_style\"}",
        "{\"pdkRegistry\":\"/absolute/path\",\"pack\":\"sky130_style\"}",
        "{\"pdkRegistry\":\".\",\"pack\":\"sky130_style\"}",
    ] {
        let responses = serve(
            &unconfigured,
            &[tool_call(1, "pdk.importSymbols", arguments)],
        );
        assert_eq!(error_code(&responses[0]), -32602, "{arguments}");
    }

    // `pack` without `pdkRegistry` names `pdkRegistry` as required,
    // on an unconfigured server (validation precedes `-32003`) and on
    // a configured one alike.
    let responses = serve(
        &unconfigured,
        &[tool_call(
            2,
            "pdk.importSymbols",
            "{\"pack\":\"sky130_style\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(
        error_message(&responses[0]).contains("pdkRegistry")
            && error_message(&responses[0]).contains("required"),
        "{}",
        error_message(&responses[0])
    );
    let configured = server_for(&pdk_project());
    let responses = serve(
        &configured,
        &[tool_call(
            3,
            "pdk.importSymbols",
            "{\"pack\":\"sky130_style\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(
        error_message(&responses[0]).contains("pdkRegistry")
            && error_message(&responses[0]).contains("required"),
        "{}",
        error_message(&responses[0])
    );

    // Well-formed arguments without an active project are `-32003`:
    // the scaffold fallback and the registry pair alike.
    for arguments in [
        "{}",
        "{\"pdkRegistry\":\"pdk-registry\",\"pack\":\"sky130_style\"}",
    ] {
        let responses = serve(
            &unconfigured,
            &[tool_call(4, "pdk.importSymbols", arguments)],
        );
        assert_eq!(error_code(&responses[0]), -32003, "{arguments}");
        assert_eq!(
            error_message(&responses[0]),
            "ICSTUDIO_ACTIVE_PROJECT is not configured"
        );
    }
}

#[test]
fn tools_list_advertises_pdk_import_symbols_after_technology_canonicalize() {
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
    assert_eq!(tools.len(), 82);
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
    assert_eq!(mutating.len(), 47);
    assert!(mutating.contains(&"pdk.importSymbols"));

    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool.get("name"))
        .filter_map(JsonValue::as_str)
        .collect();
    let position = names
        .iter()
        .position(|name| *name == "pdk.importSymbols")
        .expect("pdk.importSymbols listed");
    assert_eq!(names[position - 1], "technology.canonicalize");
    assert_eq!(names[position - 2], "technology.detach");

    // The exact mutating annotation tuple of `technology.import`.
    let tool = tools[position].clone();
    let technology_import = tools
        .iter()
        .find(|candidate| {
            candidate.get("name").and_then(JsonValue::as_str) == Some("technology.import")
        })
        .expect("technology.import listed");
    assert_eq!(
        tool.get("annotations"),
        technology_import.get("annotations")
    );
    let annotations = tool.get("annotations").unwrap();
    for hint in [
        "readOnlyHint",
        "destructiveHint",
        "idempotentHint",
        "openWorldHint",
    ] {
        assert_eq!(
            annotations.get(hint),
            Some(&JsonValue::Bool(false)),
            "{hint}"
        );
    }

    // No required arguments: both are optional, and only those two
    // string properties are accepted.
    let schema = tool.get("inputSchema").unwrap();
    let required: Vec<&str> = schema
        .get("required")
        .and_then(JsonValue::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(JsonValue::as_str)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    assert_eq!(required, Vec::<&str>::new());
    assert_eq!(
        schema.get("additionalProperties"),
        Some(&JsonValue::Bool(false))
    );
    let properties = schema.get("properties").unwrap();
    for key in ["pdkRegistry", "pack"] {
        assert_eq!(
            properties
                .get(key)
                .and_then(|property| property.get("type"))
                .and_then(JsonValue::as_str),
            Some("string"),
            "{key}"
        );
    }

    // The description carries the scaffold fallback bound and the
    // artifact-only bound.
    let description = tool
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("pdk.importSymbols description");
    for needle in ["qualified=false", "Artifact only", "sky130_style"] {
        assert!(description.contains(needle), "{description}");
    }
}
