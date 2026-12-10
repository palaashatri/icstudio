//! Stored-technology MCP surface: `technology.import`, `technology.list`,
//! `technology.show`, and `technology.export`, mirroring the CLI
//! `technology import|list|show|export` semantics and shapes over the
//! active project's [`icstudio_project::TechnologyStore`] (storage only:
//! no attachment to a library or cell, create-only with no revisioning,
//! stored bytes are the canonical LEF re-emission), project-relative path
//! discipline, and the documented error codes.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{ProjectStore, TechnologyStore, parse_lef};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-technology-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

/// An active project root under a fresh temporary directory.
fn technology_project() -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "technology-demo",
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

/// LEF fixture: two layers, one via, one macro, at DBU 2000 (not the 1000
/// default) so the summaries prove the units were read from the file.
const LEF_FIXTURE: &str = r#"VERSION 5.8 ;
UNITS
  DATABASE MICRONS 2000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal1
LAYER via1
  TYPE CUT ;
END via1
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
MACRO INVX1
  CLASS CORE ;
  SIZE 1.0 BY 2.0 ;
END INVX1
END LIBRARY
"#;

/// A second, different fixture (one layer, no vias or macros, default DBU)
/// used to prove a refused duplicate import changes nothing.
const OTHER_LEF: &str = "LAYER m1\n  TYPE ROUTING ;\n  WIDTH 0.1 ;\nEND m1\n";

#[test]
fn technology_import_list_show_and_export_round_trip() {
    let root = technology_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Import reports the CLI import summary with the exact counts.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "technology.import",
            "{\"name\":\"demo\",\"path\":\"design.lef\"}",
        )],
    );
    let imported = structured(&responses[0]).clone();
    assert_eq!(
        imported.get("name").and_then(|value| value.as_str()),
        Some("demo")
    );
    assert_eq!(
        imported.get("layers").and_then(|value| value.as_i64()),
        Some(2)
    );
    assert_eq!(
        imported.get("vias").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        imported.get("macros").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        imported
            .get("dbuPerMicron")
            .and_then(|value| value.as_i64()),
        Some(2000)
    );

    // A second import of the same file under an earlier-sorting name makes
    // the sorted order of `technology.list` observable.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "technology.import",
            "{\"name\":\"alpha\",\"path\":\"design.lef\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("name")
            .and_then(|value| value.as_str()),
        Some("alpha")
    );

    // List returns the sorted stored names in the CLI list shape.
    let responses = serve(&server, &[tool_call(3, "technology.list", "{}")]);
    let listed = structured(&responses[0]).clone();
    let technologies = listed
        .get("technologies")
        .and_then(|value| value.as_array())
        .unwrap();
    let names: Vec<Option<&str>> = technologies
        .iter()
        .map(|entry| entry.get("name").and_then(|value| value.as_str()))
        .collect();
    assert_eq!(names, [Some("alpha"), Some("demo")]);
    // The store itself agrees with the tool listing.
    assert_eq!(TechnologyStore::list(&root).unwrap(), ["alpha", "demo"]);

    // Show returns exactly the `lef.inspect` summary of the same file.
    let responses = serve(
        &server,
        &[
            tool_call(4, "technology.show", "{\"name\":\"demo\"}"),
            tool_call(5, "lef.inspect", "{\"path\":\"design.lef\"}"),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    assert_eq!(
        structured(&responses[0])
            .get("dbuPerMicron")
            .and_then(|value| value.as_i64()),
        Some(2000)
    );

    // Export truncates/replaces a pre-existing destination (parent created
    // as needed) and reports the CLI export summary.
    let output = "nested/exported.lef";
    let destination = root.join(output);
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(&destination, vec![b'x'; 10_000]).unwrap();
    let arguments = format!("{{\"name\":\"demo\",\"output\":\"{output}\"}}");
    let responses = serve(&server, &[tool_call(6, "technology.export", &arguments)]);
    let exported = structured(&responses[0]).clone();
    assert_eq!(
        exported.get("name").and_then(|value| value.as_str()),
        Some("demo")
    );
    assert_eq!(
        exported.get("output").and_then(|value| value.as_str()),
        Some(output)
    );
    assert_eq!(
        exported.get("layers").and_then(|value| value.as_i64()),
        Some(2)
    );
    assert_eq!(
        exported.get("vias").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        exported.get("macros").and_then(|value| value.as_i64()),
        Some(1)
    );
    let text = std::fs::read_to_string(&destination).expect("read exported LEF");
    assert_ne!(text, "x".repeat(10_000));
    assert_eq!(
        exported.get("bytes").and_then(|value| value.as_i64()),
        Some(text.len() as i64)
    );
    // The exported bytes parse back to exactly the imported model, and are
    // exactly the stored canonical bytes.
    let original = parse_lef(LEF_FIXTURE).expect("parse fixture LEF");
    assert_eq!(parse_lef(&text).expect("parse exported LEF"), original);
    assert_eq!(
        text,
        std::fs::read_to_string(TechnologyStore::path(&root, "demo").unwrap()).unwrap()
    );
    // The source file is unchanged by importing and exporting.
    assert_eq!(
        std::fs::read_to_string(root.join("design.lef")).unwrap(),
        LEF_FIXTURE
    );
}

#[test]
fn technology_import_refuses_a_duplicate_and_an_invalid_name_and_stores_nothing() {
    let root = technology_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    std::fs::write(root.join("other.lef"), OTHER_LEF).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            10,
            "technology.import",
            "{\"name\":\"demo\",\"path\":\"design.lef\"}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_path = TechnologyStore::path(&root, "demo").unwrap();
    let before = std::fs::read(&stored_path).unwrap();

    // A duplicate import of a *different* library is refused by name and
    // leaves the stored bytes (and therefore the stored model) unchanged.
    let responses = serve(
        &server,
        &[tool_call(
            11,
            "technology.import",
            "{\"name\":\"demo\",\"path\":\"other.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("technology 'demo' already exists"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(std::fs::read(&stored_path).unwrap(), before);
    assert_eq!(TechnologyStore::list(&root).unwrap(), ["demo"]);
    assert_eq!(
        TechnologyStore::open(&root, "demo").unwrap(),
        parse_lef(LEF_FIXTURE).unwrap()
    );

    // An invalid name is a named -32001 and stores nothing new.
    for name in ["", ".", "..", "a/b", "a\\b", "a b"] {
        let arguments = format!("{{\"name\":\"{name}\",\"path\":\"design.lef\"}}");
        let responses = serve(&server, &[tool_call(12, "technology.import", &arguments)]);
        assert_eq!(error_code(&responses[0]), -32001, "name {name:?}");
    }
    assert_eq!(TechnologyStore::list(&root).unwrap(), ["demo"]);
}

#[test]
fn technology_import_names_missing_and_malformed_inputs_and_stores_nothing() {
    let root = technology_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(
            20,
            "technology.import",
            "{\"name\":\"demo\",\"path\":\"absent.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("cannot read lef library 'absent.lef':"),
        "{}",
        error_message(&responses[0])
    );

    std::fs::write(
        root.join("malformed.lef"),
        "LAYER metal1\n  TYPE ROUTING ;\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            21,
            "technology.import",
            "{\"name\":\"demo\",\"path\":\"malformed.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("invalid lef library 'malformed.lef':"),
        "{}",
        error_message(&responses[0])
    );

    // Neither failure stored anything (not even the store directory's
    // content): the list is empty either way.
    let responses = serve(&server, &[tool_call(22, "technology.list", "{}")]);
    let listed = structured(&responses[0]);
    assert_eq!(
        listed
            .get("technologies")
            .and_then(|value| value.as_array())
            .map(|items| items.len()),
        Some(0)
    );
}

#[test]
fn technology_show_and_export_name_unknown_technologies() {
    let root = technology_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(30, "technology.show", "{\"name\":\"missing\"}"),
            tool_call(
                31,
                "technology.export",
                "{\"name\":\"missing\",\"output\":\"out.lef\"}",
            ),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32001, "{response:?}");
        assert!(
            error_message(response).contains("unknown technology 'missing'"),
            "{}",
            error_message(response)
        );
    }
    // The failed export wrote nothing.
    assert!(!root.join("out.lef").exists());
}

#[test]
fn technology_tools_reject_traversal_absolute_and_bad_arguments() {
    let root = technology_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let escape = root.parent().unwrap().join("escape-technology.lef");
    let _ = std::fs::remove_file(&escape);
    let mut requests = Vec::new();
    let mut id = 40;
    // Absolute and `..` paths are invalid parameters for the import input
    // and for the export output alike.
    for path in ["/tmp/design.lef", "../design.lef", "tech/../design.lef", ""] {
        requests.push(tool_call(
            id,
            "technology.import",
            &format!("{{\"name\":\"demo\",\"path\":\"{path}\"}}"),
        ));
        id += 1;
        requests.push(tool_call(
            id,
            "technology.export",
            &format!("{{\"name\":\"demo\",\"output\":\"{path}\"}}"),
        ));
        id += 1;
    }
    // A traversal output must not escape the active project.
    requests.push(tool_call(
        id,
        "technology.export",
        "{\"name\":\"demo\",\"output\":\"../escape-technology.lef\"}",
    ));
    id += 1;
    // Missing and wrong-typed fields are invalid parameters.
    for (tool, arguments) in [
        ("technology.show", "{}"),
        ("technology.show", "{\"name\":42}"),
        ("technology.import", "{}"),
        ("technology.import", "{\"name\":\"demo\"}"),
        ("technology.import", "{\"path\":\"design.lef\"}"),
        ("technology.import", "{\"name\":42,\"path\":\"design.lef\"}"),
        ("technology.import", "{\"name\":\"demo\",\"path\":42}"),
        ("technology.export", "{}"),
        ("technology.export", "{\"name\":\"demo\"}"),
        ("technology.export", "{\"output\":\"out.lef\"}"),
        ("technology.export", "{\"name\":42,\"output\":\"out.lef\"}"),
        ("technology.export", "{\"name\":\"demo\",\"output\":42}"),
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
    // Nothing was stored or written by any rejected call.
    assert_eq!(TechnologyStore::list(&root).unwrap(), Vec::<String>::new());
    assert!(!root.join("out.lef").exists());
    assert!(!escape.exists(), "no file may escape the active project");
}

#[test]
fn technology_tools_require_an_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            tool_call(60, "technology.list", "{}"),
            tool_call(61, "technology.show", "{\"name\":\"demo\"}"),
            tool_call(
                62,
                "technology.import",
                "{\"name\":\"demo\",\"path\":\"design.lef\"}",
            ),
            tool_call(
                63,
                "technology.export",
                "{\"name\":\"demo\",\"output\":\"out.lef\"}",
            ),
            // Parameter validation precedes the active-project check, as
            // in the neighbouring LEF tools.
            tool_call(
                64,
                "technology.import",
                "{\"name\":\"demo\",\"path\":\"../design.lef\"}",
            ),
            tool_call(65, "technology.show", "{}"),
            tool_call(
                66,
                "technology.export",
                "{\"name\":\"demo\",\"output\":\"/tmp/out.lef\"}",
            ),
        ],
    );
    for response in &responses[..4] {
        assert_eq!(error_code(response), -32003, "{response:?}");
    }
    for response in &responses[4..] {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
}

#[test]
fn technology_tools_advertise_honest_annotations() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":70,\"method\":\"tools/list\",\"params\":{}}".to_string()],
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

    // list/show are read-only (and stay out of the parity mutating
    // inventory); list takes no arguments.
    let list = find("technology.list");
    assert_eq!(
        list.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(required(list), Vec::<String>::new());

    let show = find("technology.show");
    assert_eq!(
        show.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(true))
    );
    assert_eq!(required(show), ["name"]);

    // import/export write, so they are honestly not read-only (and join
    // the parity mutating-tool inventory), but neither is annotated
    // destructive: import is create-only and export truncates/replaces
    // its destination like `lef.emit`.
    let import = find("technology.import");
    let annotations = import.get("annotations").unwrap();
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("destructiveHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(required(import), ["name", "path"]);

    let export = find("technology.export");
    let annotations = export.get("annotations").unwrap();
    assert_eq!(
        annotations.get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        annotations.get("destructiveHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(required(export), ["name", "output"]);
}
