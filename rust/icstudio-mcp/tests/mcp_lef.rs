//! LEF MCP surface: `lef.inspect`, `lef.emit`, and `lef.technology`,
//! mirroring the CLI `lef inspect` / `lef emit` / `lef technology`
//! shapes and semantics (bounded lists at 64 with exact counts,
//! serialize-before-write, truncate/replace, named
//! read/invalid/emit/write errors, read-only technology conversion),
//! project-relative path discipline, and the documented error codes.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{ProjectStore, parse_lef};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-lef-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// An active project root under a fresh temporary directory.
fn lef_project() -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "lef-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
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

/// LEF fixture for `lef.inspect`/`lef.emit`/`lef.technology`, adapted
/// from the CLI `lef inspect|emit|technology` fixture:
/// routing/cut/masterslice layers, one via,
/// a fully described macro, and a bare macro with no class/size/site/OBS.
/// DBU is 2000 (not the 1000 default) so the inspect summary proves it
/// was read from the file.
const LEF_FIXTURE: &str = r#"VERSION 5.8 ;
BUSBITCHARS "[]" ;
DIVIDERCHAR "/" ;
UNITS
  DATABASE MICRONS 2000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
END via1
LAYER OVERLAP
  TYPE MASTERSLICE ;
END OVERLAP
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
MACRO INVX1
  CLASS CORE ;
  SIZE 1.0 BY 2.0 ;
  ORIGIN 0 0 ;
  SITE core ;
  OBS
    LAYER metal1 ;
    RECT 0.10 0.10 0.90 0.30 ;
    LAYER via1 ;
    RECT 0.10 1.10 0.90 1.30 ;
  END
END INVX1
MACRO BUFX2
END BUFX2
END LIBRARY
"#;

#[test]
fn lef_inspect_reports_the_library_summary() {
    let root = lef_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(1, "lef.inspect", "{\"path\":\"design.lef\"}")],
    );
    let inspected = structured(&responses[0]).clone();
    assert_eq!(
        inspected.get("version").and_then(|value| value.as_str()),
        Some("5.8")
    );
    assert_eq!(
        inspected
            .get("busbitchars")
            .and_then(|value| value.as_str()),
        Some("[]")
    );
    assert_eq!(
        inspected
            .get("dividerchar")
            .and_then(|value| value.as_str()),
        Some("/")
    );
    assert_eq!(
        inspected
            .get("dbuPerMicron")
            .and_then(|value| value.as_i64()),
        Some(2000)
    );
    assert_eq!(
        inspected.get("layerCount").and_then(|value| value.as_i64()),
        Some(3)
    );
    let layers = inspected
        .get("layers")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(layers.len(), 3);
    for (index, (name, kind)) in [
        ("metal1", "ROUTING"),
        ("via1", "CUT"),
        ("OVERLAP", "MASTERSLICE"),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            layers[index].get("name").and_then(|value| value.as_str()),
            Some(name),
            "layer {index}"
        );
        assert_eq!(
            layers[index].get("type").and_then(|value| value.as_str()),
            Some(kind),
            "layer {index}"
        );
    }
    assert_eq!(
        inspected.get("viaCount").and_then(|value| value.as_i64()),
        Some(1)
    );
    let vias = inspected
        .get("vias")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(vias.len(), 1);
    assert_eq!(vias[0].as_str(), Some("VIA12"));
    assert_eq!(
        inspected.get("macroCount").and_then(|value| value.as_i64()),
        Some(2)
    );
    let macros = inspected
        .get("macros")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(macros.len(), 2);
    let invx1 = &macros[0];
    assert_eq!(
        invx1.get("name").and_then(|value| value.as_str()),
        Some("INVX1")
    );
    assert_eq!(
        invx1.get("class").and_then(|value| value.as_str()),
        Some("CORE")
    );
    let size = invx1
        .get("size")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(size.len(), 2);
    assert_eq!(size[0].as_f64(), Some(1.0));
    assert_eq!(size[1].as_f64(), Some(2.0));
    assert_eq!(
        invx1.get("site").and_then(|value| value.as_str()),
        Some("core")
    );
    assert_eq!(
        invx1.get("obsCount").and_then(|value| value.as_i64()),
        Some(2)
    );
    // The bare macro carries JSON nulls, not omitted keys.
    let bufx2 = &macros[1];
    assert_eq!(
        bufx2.get("name").and_then(|value| value.as_str()),
        Some("BUFX2")
    );
    assert_eq!(bufx2.get("class"), Some(&JsonValue::Null));
    assert_eq!(bufx2.get("size"), Some(&JsonValue::Null));
    assert_eq!(bufx2.get("site"), Some(&JsonValue::Null));
    assert_eq!(
        bufx2.get("obsCount").and_then(|value| value.as_i64()),
        Some(0)
    );

    // A headerless LEF reports a null version and the parser defaults.
    std::fs::write(
        root.join("minimal.lef"),
        "LAYER m1\n  TYPE ROUTING ;\n  WIDTH 0.1 ;\nEND m1\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(2, "lef.inspect", "{\"path\":\"minimal.lef\"}")],
    );
    let inspected = structured(&responses[0]);
    assert_eq!(inspected.get("version"), Some(&JsonValue::Null));
    assert_eq!(
        inspected
            .get("busbitchars")
            .and_then(|value| value.as_str()),
        Some("[]")
    );
    assert_eq!(
        inspected
            .get("dividerchar")
            .and_then(|value| value.as_str()),
        Some("/")
    );
    assert_eq!(
        inspected
            .get("dbuPerMicron")
            .and_then(|value| value.as_i64()),
        Some(1000)
    );
    assert_eq!(
        inspected.get("layerCount").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        inspected.get("viaCount").and_then(|value| value.as_i64()),
        Some(0)
    );
    assert_eq!(
        inspected.get("macroCount").and_then(|value| value.as_i64()),
        Some(0)
    );
}

#[test]
fn lef_inspect_bounds_lists_but_keeps_exact_counts() {
    let root = lef_project();
    let mut text = String::from("VERSION 5.8 ;\n");
    for index in 0..70 {
        text.push_str(&format!("LAYER L{index}\n  TYPE ROUTING ;\nEND L{index}\n"));
    }
    for index in 0..65 {
        text.push_str(&format!("VIA V{index}\nEND V{index}\n"));
    }
    for index in 0..65 {
        text.push_str(&format!("MACRO M{index}\nEND M{index}\n"));
    }
    text.push_str("END LIBRARY\n");
    std::fs::write(root.join("many.lef"), &text).unwrap();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(3, "lef.inspect", "{\"path\":\"many.lef\"}")],
    );
    let inspected = structured(&responses[0]);
    assert_eq!(
        inspected.get("layerCount").and_then(|value| value.as_i64()),
        Some(70)
    );
    assert_eq!(
        inspected
            .get("layers")
            .and_then(|value| value.as_array())
            .unwrap()
            .len(),
        64
    );
    assert_eq!(
        inspected.get("viaCount").and_then(|value| value.as_i64()),
        Some(65)
    );
    assert_eq!(
        inspected
            .get("vias")
            .and_then(|value| value.as_array())
            .unwrap()
            .len(),
        64
    );
    assert_eq!(
        inspected.get("macroCount").and_then(|value| value.as_i64()),
        Some(65)
    );
    assert_eq!(
        inspected
            .get("macros")
            .and_then(|value| value.as_array())
            .unwrap()
            .len(),
        64
    );
}

#[test]
fn lef_emit_round_trips_and_overwrites_the_output() {
    let root = lef_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    // A nested output exercises parent-directory creation, and the
    // pre-existing sentinel exercises the truncate/replace policy
    // (mirroring `layout export`/`results export`).
    let output = "nested/emitted.lef";
    let destination = root.join(output);
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(&destination, vec![b'x'; 10_000]).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = format!("{{\"path\":\"design.lef\",\"output\":\"{output}\"}}");
    let responses = serve(&server, &[tool_call(4, "lef.emit", &arguments)]);
    let emitted = structured(&responses[0]).clone();
    assert_eq!(
        emitted.get("output").and_then(|value| value.as_str()),
        Some(output)
    );
    assert_eq!(
        emitted.get("layers").and_then(|value| value.as_i64()),
        Some(3)
    );
    assert_eq!(
        emitted.get("vias").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        emitted.get("macros").and_then(|value| value.as_i64()),
        Some(2)
    );
    let text = std::fs::read_to_string(&destination).expect("read emitted LEF");
    assert_ne!(text, "x".repeat(10_000));
    assert_eq!(
        emitted.get("bytes").and_then(|value| value.as_i64()),
        Some(text.len() as i64)
    );
    // The emitted file parses back to exactly the parsed input model.
    let original = parse_lef(LEF_FIXTURE).expect("parse fixture LEF");
    let reparsed = parse_lef(&text).expect("parse emitted LEF");
    assert_eq!(reparsed, original);
    // The input file is unchanged by emitting.
    assert_eq!(
        std::fs::read_to_string(root.join("design.lef")).unwrap(),
        LEF_FIXTURE
    );

    // A not-yet-existing parent directory is created as well.
    let nested_output = "deep/nested/emitted.lef";
    let nested_destination = root.join(nested_output);
    assert!(!nested_destination.parent().unwrap().exists());
    let arguments = format!("{{\"path\":\"design.lef\",\"output\":\"{nested_output}\"}}");
    let responses = serve(&server, &[tool_call(5, "lef.emit", &arguments)]);
    assert_eq!(
        structured(&responses[0])
            .get("output")
            .and_then(|value| value.as_str()),
        Some(nested_output)
    );
    let reparsed =
        parse_lef(&std::fs::read_to_string(&nested_destination).unwrap()).expect("parse emitted");
    assert_eq!(reparsed, original);
}

#[test]
fn lef_inspect_and_emit_name_missing_and_malformed_inputs_and_write_nothing() {
    let root = lef_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let output = root.join("emitted.lef");

    // A missing input is named with the path as given, in both tools,
    // and emit writes nothing.
    for (id, tool, arguments) in [
        (10, "lef.inspect", "{\"path\":\"absent.lef\"}"),
        (
            11,
            "lef.emit",
            "{\"path\":\"absent.lef\",\"output\":\"emitted.lef\"}",
        ),
    ] {
        let responses = serve(&server, &[tool_call(id, tool, arguments)]);
        assert_eq!(error_code(&responses[0]), -32001, "{tool}");
        assert!(
            error_message(&responses[0]).contains("cannot read lef library 'absent.lef':"),
            "{tool}: {}",
            error_message(&responses[0])
        );
        assert!(!output.exists(), "{tool} wrote the output");
    }

    // Malformed LEF (unterminated LAYER) is named in both tools, and
    // emit writes nothing.
    std::fs::write(
        root.join("malformed.lef"),
        "LAYER metal1\n  TYPE ROUTING ;\n",
    )
    .unwrap();
    for (id, tool, arguments) in [
        (12, "lef.inspect", "{\"path\":\"malformed.lef\"}"),
        (
            13,
            "lef.emit",
            "{\"path\":\"malformed.lef\",\"output\":\"emitted.lef\"}",
        ),
    ] {
        let responses = serve(&server, &[tool_call(id, tool, arguments)]);
        assert_eq!(error_code(&responses[0]), -32001, "{tool}");
        assert!(
            error_message(&responses[0]).contains("invalid lef library 'malformed.lef':"),
            "{tool}: {}",
            error_message(&responses[0])
        );
        assert!(!output.exists(), "{tool} wrote the output");
    }
}

#[test]
fn lef_tools_reject_absolute_parent_and_bad_arguments_and_write_nothing() {
    let root = lef_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let escape = root.parent().unwrap().join("escape-emitted.lef");
    let _ = std::fs::remove_file(&escape);
    let mut requests = Vec::new();
    let mut id = 20;
    // Absolute and `..` paths are invalid parameters for both tools and
    // for both `lef.emit` arguments.
    for path in ["/tmp/design.lef", "../design.lef", "tech/../design.lef", ""] {
        requests.push(tool_call(
            id,
            "lef.inspect",
            &format!("{{\"path\":\"{path}\"}}"),
        ));
        id += 1;
        requests.push(tool_call(
            id,
            "lef.emit",
            &format!("{{\"path\":\"{path}\",\"output\":\"emitted.lef\"}}"),
        ));
        id += 1;
        requests.push(tool_call(
            id,
            "lef.emit",
            &format!("{{\"path\":\"design.lef\",\"output\":\"{path}\"}}"),
        ));
        id += 1;
    }
    // A traversal output must not escape the active project.
    requests.push(tool_call(
        id,
        "lef.emit",
        "{\"path\":\"design.lef\",\"output\":\"../escape-emitted.lef\"}",
    ));
    id += 1;
    // Missing and wrong-typed fields are invalid parameters.
    for (tool, arguments) in [
        ("lef.inspect", "{}"),
        ("lef.inspect", "{\"path\":42}"),
        ("lef.emit", "{}"),
        ("lef.emit", "{\"path\":\"design.lef\"}"),
        ("lef.emit", "{\"output\":\"emitted.lef\"}"),
        ("lef.emit", "{\"path\":42,\"output\":\"emitted.lef\"}"),
        ("lef.emit", "{\"path\":\"design.lef\",\"output\":42}"),
    ] {
        requests.push(tool_call(id, tool, arguments));
        id += 1;
    }
    let responses = serve(&server, &requests);
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(
            error_code(response),
            -32602,
            "response {index}: {response:?}"
        );
    }
    assert!(!root.join("emitted.lef").exists());
    assert!(!escape.exists(), "no file may escape the active project");
}

#[test]
fn lef_tools_require_an_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            tool_call(40, "lef.inspect", "{\"path\":\"design.lef\"}"),
            tool_call(
                41,
                "lef.emit",
                "{\"path\":\"design.lef\",\"output\":\"emitted.lef\"}",
            ),
            // Path validation precedes the active-project check, as in
            // the layout tools.
            tool_call(42, "lef.inspect", "{\"path\":\"../design.lef\"}"),
            tool_call(43, "lef.inspect", "{}"),
            tool_call(44, "lef.technology", "{\"path\":\"design.lef\"}"),
            tool_call(45, "lef.technology", "{\"path\":\"../design.lef\"}"),
            tool_call(
                46,
                "lef.technology",
                "{\"path\":\"design.lef\",\"name\":\"\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32003);
    assert_eq!(error_code(&responses[2]), -32602);
    assert_eq!(error_code(&responses[3]), -32602);
    assert_eq!(error_code(&responses[4]), -32003);
    // Parameter validation (traversal, empty name) precedes the
    // active-project check, as for `lef.inspect` above.
    assert_eq!(error_code(&responses[5]), -32602);
    assert_eq!(error_code(&responses[6]), -32602);
}

#[test]
fn lef_tools_advertise_honest_annotations() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":50,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let tools = responses[0]
        .get("result")
        .unwrap()
        .get("tools")
        .unwrap()
        .as_array()
        .unwrap();
    let inspect = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("lef.inspect"))
        .expect("lef.inspect tool");
    let annotations = inspect.get("annotations").expect("annotations");
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    let required: Vec<&str> = inspect
        .get("inputSchema")
        .unwrap()
        .get("required")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["path"]);

    let emit = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("lef.emit"))
        .expect("lef.emit tool");
    let annotations = emit.get("annotations").expect("annotations");
    // `lef.emit` writes a file, so it is honestly not read-only (and it
    // therefore joins the parity mutating-tool inventory), but it is
    // not annotated destructive like a store patch.
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("destructiveHint"),
        Some(&JsonValue::Bool(false))
    );
    let required: Vec<&str> = emit
        .get("inputSchema")
        .unwrap()
        .get("required")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["path", "output"]);

    // `lef.technology` converts in memory only, so it is read-only like
    // `lef.inspect` (and stays out of the parity mutating-tool inventory);
    // only `path` is required and `name` defaults to `"lef"`.
    let technology = tools
        .iter()
        .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some("lef.technology"))
        .expect("lef.technology tool");
    let annotations = technology.get("annotations").expect("annotations");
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
    let schema = technology.get("inputSchema").unwrap();
    let required: Vec<&str> = schema
        .get("required")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(JsonValue::as_str)
        .collect();
    assert_eq!(required, ["path"]);
    let name = schema
        .get("properties")
        .unwrap()
        .get("name")
        .expect("name property");
    assert_eq!(name.get("type").and_then(JsonValue::as_str), Some("string"));
    assert_eq!(name.get("default").and_then(JsonValue::as_str), Some("lef"));
}

/// Asserts one `lef.technology` structured value equals a direct
/// `to_technology(name)` conversion field by field.
fn assert_technology_matches(converted: &JsonValue, expected: &icstudio_project::Technology) {
    assert_eq!(
        converted.get("name").and_then(|value| value.as_str()),
        Some(expected.name.as_str())
    );
    assert_eq!(
        converted
            .get("dbuPerMicron")
            .and_then(|value| value.as_i64()),
        Some(expected.dbu_per_micron)
    );
    assert_eq!(
        converted.get("layerCount").and_then(|value| value.as_i64()),
        Some(expected.layers.len() as i64)
    );
    let layers = converted
        .get("layers")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(layers.len(), expected.layers.len().min(64));
    for (index, expected_layer) in expected.layers.iter().take(64).enumerate() {
        let layer = &layers[index];
        assert_eq!(
            layer.get("name").and_then(|value| value.as_str()),
            Some(expected_layer.name.as_str()),
            "layer {index}"
        );
        assert_eq!(
            layer.get("purpose").and_then(|value| value.as_str()),
            Some(expected_layer.purpose.as_str()),
            "layer {index}"
        );
        assert_eq!(
            layer.get("gdsLayer").and_then(|value| value.as_i64()),
            Some(i64::from(expected_layer.gds_layer)),
            "layer {index}"
        );
        assert_eq!(
            layer.get("gdsDatatype").and_then(|value| value.as_i64()),
            Some(i64::from(expected_layer.gds_datatype)),
            "layer {index}"
        );
        assert_eq!(
            layer.get("type").and_then(|value| value.as_str()),
            Some(expected_layer.layer_type.as_str()),
            "layer {index}"
        );
    }
}

#[test]
fn lef_technology_reports_the_converted_layers() {
    let root = lef_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Direct conversion is the oracle: the tool output must equal it
    // field by field. Routing gets purpose "drawing", cut gets "cut",
    // and the MASTERSLICE layer (OVERLAP) is excluded.
    let library = parse_lef(LEF_FIXTURE).expect("parse fixture LEF");
    let expected_default = library.to_technology("lef");
    assert_eq!(expected_default.dbu_per_micron, 2000);
    assert_eq!(expected_default.layers.len(), 2);
    assert!(expected_default.layer("OVERLAP").is_none());

    // Without `name` the technology name defaults to "lef".
    let responses = serve(
        &server,
        &[tool_call(60, "lef.technology", "{\"path\":\"design.lef\"}")],
    );
    let converted = structured(&responses[0]).clone();
    assert_technology_matches(&converted, &expected_default);
    let layers = converted
        .get("layers")
        .and_then(|value| value.as_array())
        .unwrap();
    assert!(
        layers
            .iter()
            .all(|layer| layer.get("name").and_then(|value| value.as_str()) != Some("OVERLAP")),
        "MASTERSLICE layers must be excluded: {converted:?}"
    );
    // The fixture's included layers, spelled out: metal1 is routing
    // (gds 1/0, "drawing") and via1 is cut (gds 2/1, "cut").
    assert_eq!(
        layers[0].get("name").and_then(|value| value.as_str()),
        Some("metal1")
    );
    assert_eq!(
        layers[0].get("purpose").and_then(|value| value.as_str()),
        Some("drawing")
    );
    assert_eq!(
        layers[0].get("gdsLayer").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        layers[0]
            .get("gdsDatatype")
            .and_then(|value| value.as_i64()),
        Some(0)
    );
    assert_eq!(
        layers[0].get("type").and_then(|value| value.as_str()),
        Some("ROUTING")
    );
    assert_eq!(
        layers[1].get("name").and_then(|value| value.as_str()),
        Some("via1")
    );
    assert_eq!(
        layers[1].get("purpose").and_then(|value| value.as_str()),
        Some("cut")
    );
    assert_eq!(
        layers[1].get("gdsLayer").and_then(|value| value.as_i64()),
        Some(2)
    );
    assert_eq!(
        layers[1]
            .get("gdsDatatype")
            .and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        layers[1].get("type").and_then(|value| value.as_str()),
        Some("CUT")
    );

    // A custom `name` is honoured; everything else still equals the
    // direct conversion under that name.
    let expected_named = library.to_technology("demo-tech");
    let responses = serve(
        &server,
        &[tool_call(
            61,
            "lef.technology",
            "{\"path\":\"design.lef\",\"name\":\"demo-tech\"}",
        )],
    );
    assert_technology_matches(structured(&responses[0]), &expected_named);

    // The conversion is read-only: the input file is unchanged.
    assert_eq!(
        std::fs::read_to_string(root.join("design.lef")).unwrap(),
        LEF_FIXTURE
    );
}

#[test]
fn lef_technology_bounds_lists_but_keeps_exact_counts() {
    let root = lef_project();
    let mut text = String::from("VERSION 5.8 ;\n");
    for index in 0..70 {
        text.push_str(&format!("LAYER L{index}\n  TYPE ROUTING ;\nEND L{index}\n"));
    }
    text.push_str("END LIBRARY\n");
    std::fs::write(root.join("many.lef"), &text).unwrap();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(62, "lef.technology", "{\"path\":\"many.lef\"}")],
    );
    let converted = structured(&responses[0]).clone();
    // The direct conversion is the oracle for the untruncated view.
    let expected = parse_lef(&text).unwrap().to_technology("lef");
    assert_technology_matches(&converted, &expected);
    assert_eq!(
        converted.get("name").and_then(|value| value.as_str()),
        Some("lef")
    );
    assert_eq!(
        converted.get("layerCount").and_then(|value| value.as_i64()),
        Some(70)
    );
    let layers = converted
        .get("layers")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(layers.len(), 64);
    assert_eq!(
        layers[0].get("name").and_then(|value| value.as_str()),
        Some("L0")
    );
    assert_eq!(
        layers[0].get("gdsLayer").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        layers[0]
            .get("gdsDatatype")
            .and_then(|value| value.as_i64()),
        Some(0)
    );
    let last = layers.last().unwrap();
    assert_eq!(
        last.get("name").and_then(|value| value.as_str()),
        Some("L63")
    );
    assert_eq!(
        last.get("gdsLayer").and_then(|value| value.as_i64()),
        Some(64)
    );
    assert_eq!(
        last.get("gdsDatatype").and_then(|value| value.as_i64()),
        Some(63)
    );
}

#[test]
fn lef_technology_names_missing_and_malformed_inputs_and_rejects_bad_arguments() {
    let root = lef_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // A missing input is named with the path as given.
    let responses = serve(
        &server,
        &[tool_call(70, "lef.technology", "{\"path\":\"absent.lef\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("cannot read lef library 'absent.lef':"),
        "{}",
        error_message(&responses[0])
    );

    // Malformed LEF (unterminated LAYER) is named.
    std::fs::write(
        root.join("malformed.lef"),
        "LAYER metal1\n  TYPE ROUTING ;\n",
    )
    .unwrap();
    let requests = vec![
        tool_call(71, "lef.technology", "{\"path\":\"malformed.lef\"}"),
        // Absolute and `..` paths are invalid parameters.
        tool_call(72, "lef.technology", "{\"path\":\"/tmp/design.lef\"}"),
        tool_call(73, "lef.technology", "{\"path\":\"../design.lef\"}"),
        tool_call(74, "lef.technology", "{\"path\":\"tech/../design.lef\"}"),
        tool_call(75, "lef.technology", "{\"path\":\"\"}"),
        // Missing and wrong-typed fields, including an empty `name`
        // (the CLI `--name requires a non-empty value` usage error).
        tool_call(76, "lef.technology", "{}"),
        tool_call(77, "lef.technology", "{\"path\":42}"),
        tool_call(
            78,
            "lef.technology",
            "{\"path\":\"design.lef\",\"name\":42}",
        ),
        tool_call(
            79,
            "lef.technology",
            "{\"path\":\"design.lef\",\"name\":null}",
        ),
        tool_call(
            80,
            "lef.technology",
            "{\"path\":\"design.lef\",\"name\":\"\"}",
        ),
    ];
    let responses = serve(&server, &requests);
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("invalid lef library 'malformed.lef':"),
        "{}",
        error_message(&responses[0])
    );
    for (index, response) in responses[1..].iter().enumerate() {
        assert_eq!(
            error_code(response),
            -32602,
            "response {}: {response:?}",
            index + 1
        );
    }
    // Nothing was written or changed by any rejected call.
    assert_eq!(
        std::fs::read_to_string(root.join("design.lef")).unwrap(),
        LEF_FIXTURE
    );
}
