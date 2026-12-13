//! Stored-technology MCP surface: `technology.import`, `technology.update`,
//! `technology.list`, `technology.show`, `technology.attached`,
//! `technology.attach`, `technology.detach`, and `technology.export`,
//! mirroring
//! the CLI `technology import|update|list|show|export` semantics and shapes
//! over the active project's [`icstudio_project::TechnologyStore`] (storage
//! only: no attachment to a library or cell, create-only at revision 1
//! with a revision-checked update, stored bytes are the canonical LEF
//! re-emission), project-relative path discipline, and the documented
//! error codes.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{ProjectStore, TechnologyStore, parse_lef, write_lef};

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

/// LEF fixture for `technology.canonicalize`: a MASTERSLICE layer
/// (excluded by the conversion) plus routing/CUT layers carrying
/// DIRECTION/WIDTH/SPACING/PITCH, so the `.ictech` sibling proves
/// the routing attributes survived the canonical bridge.
const CANONICAL_LEF_FIXTURE: &str = r#"VERSION 5.8 ;
UNITS
  DATABASE MICRONS 2000 ;
END UNITS
LAYER OVERLAP
  TYPE MASTERSLICE ;
END OVERLAP
LAYER metal1
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  WIDTH 0.20 ;
  SPACING 0.10 ;
  PITCH 0.40 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
  SPACING 0.20 ;
END via1
LAYER metal2
  TYPE ROUTING ;
  DIRECTION horizontal ;
  WIDTH 0.30 ;
  SPACING 0.05 ;
  PITCH 0.35 ;
END metal2
END LIBRARY
"#;

/// Workspace-session file text in the shape the GUI `WorkspaceFile`
/// writer emits (`schemaVersion` 1, the default Hierarchy preset as
/// `current`, every additive session field present, no saved
/// workspaces), with `attached` as the raw JSON fragment for
/// `attachedTechnology` -- or `None` to omit the key entirely, as a
/// file written before the attached-technology session field existed
/// would look.
fn workspace_json(attached: Option<&str>) -> String {
    let attached_line = match attached {
        Some(raw) => format!("  \"attachedTechnology\": {raw},\n"),
        None => String::new(),
    };
    format!(
        "{{\n\
         \x20 \"schemaVersion\": 1,\n\
         \x20 \"current\": {{\n\
         \x20   \"activity\": \"hierarchy\",\n\
         \x20   \"docks\": [\n\
         \x20     {{\"dock\": \"left\", \"collapsed\": false, \"active\": \"hierarchy\", \"tabs\": [\"hierarchy\", \"signals\", \"markers\"]}},\n\
         \x20     {{\"dock\": \"right\", \"collapsed\": false, \"active\": \"inspector\", \"tabs\": [\"inspector\", \"review\"]}},\n\
         \x20     {{\"dock\": \"bottom\", \"collapsed\": false, \"active\": null, \"tabs\": []}}\n\
         \x20   ]\n\
         \x20 }},\n\
         \x20 \"displayResourcesPath\": null,\n\
         \x20 \"routerOptions\": null,\n\
         {attached_line}\
         \x20 \"saved\": {{}}\n\
         }}\n"
    )
}

/// Writes `text` as the workspace-session file of the project at `root`
/// (`.icstudio/workspace.json`, the GUI writer's location).
fn write_workspace(root: &Path, text: &str) {
    let directory = root.join(".icstudio");
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("workspace.json"), text).unwrap();
}

/// Path of the workspace-session file of the project at `root`.
fn workspace_path(root: &Path) -> PathBuf {
    root.join(".icstudio").join("workspace.json")
}

/// The seeded `routerOptions` object text used to prove attach/detach
/// preserve the other session keys verbatim.
const SEEDED_ROUTER_OPTIONS: &str =
    "{\"width\": 40, \"clearance\": 30, \"grid\": 25, \"viaCost\": 7, \"maxRipupIterations\": 3}";

/// A GUI-shaped workspace session with non-default session fields worth
/// preserving (`displayResourcesPath`, a full `routerOptions` object),
/// and `attached` as the raw JSON fragment for `attachedTechnology`.
fn seeded_workspace_json(attached: Option<&str>) -> String {
    workspace_json(attached)
        .replace(
            "\"displayResourcesPath\": null",
            "\"displayResourcesPath\": \"displays/demo.display\"",
        )
        .replace(
            "\"routerOptions\": null",
            &format!("\"routerOptions\": {SEEDED_ROUTER_OPTIONS}"),
        )
}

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
fn technology_update_replaces_at_the_expected_revision_and_bumps_it() {
    let root = technology_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    std::fs::write(root.join("other.lef"), OTHER_LEF).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            23,
            "technology.import",
            "{\"name\":\"demo\",\"path\":\"design.lef\"}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    assert_eq!(TechnologyStore::revision(&root, "demo").unwrap(), 1);

    // Updating at the current revision succeeds, reports the new revision
    // in the CLI update summary shape, and stores the new library.
    let responses = serve(
        &server,
        &[tool_call(
            24,
            "technology.update",
            "{\"name\":\"demo\",\"path\":\"other.lef\",\"expectedRevision\":1}",
        )],
    );
    let updated = structured(&responses[0]).clone();
    let expected_library = parse_lef(OTHER_LEF).unwrap();
    assert_eq!(
        updated.get("name").and_then(|value| value.as_str()),
        Some("demo")
    );
    assert_eq!(
        updated.get("revision").and_then(|value| value.as_i64()),
        Some(2)
    );
    assert_eq!(
        updated.get("layers").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        updated.get("vias").and_then(|value| value.as_i64()),
        Some(0)
    );
    assert_eq!(
        updated.get("macros").and_then(|value| value.as_i64()),
        Some(0)
    );
    assert_eq!(
        updated.get("dbuPerMicron").and_then(|value| value.as_i64()),
        Some(expected_library.dbu_per_micron)
    );

    // The store is at revision 2 and holds the canonical re-emission of
    // the new library, not the original file text.
    assert_eq!(TechnologyStore::revision(&root, "demo").unwrap(), 2);
    assert_eq!(
        std::fs::read(TechnologyStore::revision_path(&root, "demo").unwrap()).unwrap(),
        b"2"
    );
    assert_eq!(
        std::fs::read_to_string(TechnologyStore::path(&root, "demo").unwrap()).unwrap(),
        write_lef(&expected_library).unwrap()
    );
    assert_eq!(
        TechnologyStore::open(&root, "demo").unwrap(),
        expected_library
    );

    // `technology.show` now reflects the updated library, exactly as
    // `lef.inspect` of the update input does.
    let responses = serve(
        &server,
        &[
            tool_call(25, "technology.show", "{\"name\":\"demo\"}"),
            tool_call(26, "lef.inspect", "{\"path\":\"other.lef\"}"),
        ],
    );
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
}

#[test]
fn technology_update_rejects_stale_and_zero_revisions_and_writes_nothing() {
    let root = technology_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    std::fs::write(root.join("other.lef"), OTHER_LEF).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            27,
            "technology.import",
            "{\"name\":\"demo\",\"path\":\"design.lef\"}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let responses = serve(
        &server,
        &[tool_call(
            28,
            "technology.update",
            "{\"name\":\"demo\",\"path\":\"other.lef\",\"expectedRevision\":1}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("revision")
            .and_then(|value| value.as_i64()),
        Some(2)
    );
    let stored_path = TechnologyStore::path(&root, "demo").unwrap();
    let sidecar_path = TechnologyStore::revision_path(&root, "demo").unwrap();
    let lef_before = std::fs::read(&stored_path).unwrap();
    let rev_before = std::fs::read(&sidecar_path).unwrap();

    // A stale expectation (1 against current 2) and expected revision 0
    // (never valid for a stored technology, which is at revision >= 1)
    // both conflict with the store's wording and write nothing.
    for (id, expected) in [(29, 1_i64), (30, 0_i64)] {
        let arguments = format!(
            "{{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":{expected}}}"
        );
        let responses = serve(&server, &[tool_call(id, "technology.update", &arguments)]);
        assert_eq!(error_code(&responses[0]), -32004, "{responses:?}");
        assert_eq!(
            error_message(&responses[0]),
            format!("revision conflict: expected {expected}, current 2")
        );
        assert_eq!(std::fs::read(&stored_path).unwrap(), lef_before);
        assert_eq!(std::fs::read(&sidecar_path).unwrap(), rev_before);
    }
    assert_eq!(
        TechnologyStore::open(&root, "demo").unwrap(),
        parse_lef(OTHER_LEF).unwrap()
    );
    assert_eq!(TechnologyStore::revision(&root, "demo").unwrap(), 2);
}

#[test]
fn technology_update_names_unknown_technologies_and_parses_before_the_store() {
    let root = technology_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    std::fs::write(
        root.join("malformed.lef"),
        "LAYER metal1\n  TYPE ROUTING ;\n",
    )
    .unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            31,
            "technology.import",
            "{\"name\":\"demo\",\"path\":\"design.lef\"}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_path = TechnologyStore::path(&root, "demo").unwrap();
    let before = std::fs::read(&stored_path).unwrap();

    // An unknown technology is the store's named error.
    let responses = serve(
        &server,
        &[tool_call(
            32,
            "technology.update",
            "{\"name\":\"missing\",\"path\":\"design.lef\",\"expectedRevision\":1}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("unknown technology 'missing'"),
        "{}",
        error_message(&responses[0])
    );

    // A missing input names the read failure, as `technology.import` does.
    let responses = serve(
        &server,
        &[tool_call(
            33,
            "technology.update",
            "{\"name\":\"demo\",\"path\":\"absent.lef\",\"expectedRevision\":1}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("cannot read lef library 'absent.lef':"),
        "{}",
        error_message(&responses[0])
    );

    // Malformed LEF is a parse error naming the input; because the input
    // is parsed before any store access, malformed LEF under an unknown
    // name still reports the parse error rather than the unknown name.
    for (id, name) in [(34, "demo"), (35, "missing")] {
        let arguments =
            format!("{{\"name\":\"{name}\",\"path\":\"malformed.lef\",\"expectedRevision\":1}}");
        let responses = serve(&server, &[tool_call(id, "technology.update", &arguments)]);
        assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
        assert!(
            error_message(&responses[0]).contains("invalid lef library 'malformed.lef':"),
            "{}",
            error_message(&responses[0])
        );
    }

    // None of the failures touched the stored technology.
    assert_eq!(std::fs::read(&stored_path).unwrap(), before);
    assert_eq!(TechnologyStore::revision(&root, "demo").unwrap(), 1);
    assert_eq!(TechnologyStore::list(&root).unwrap(), ["demo"]);
}

#[test]
fn technology_update_requires_a_non_negative_integer_expected_revision() {
    let root = technology_project();
    std::fs::write(root.join("design.lef"), LEF_FIXTURE).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            36,
            "technology.import",
            "{\"name\":\"demo\",\"path\":\"design.lef\"}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let stored_path = TechnologyStore::path(&root, "demo").unwrap();
    let before = std::fs::read(&stored_path).unwrap();

    // Missing, wrong-typed, float, and negative revisions are all invalid
    // parameters, as are missing or wrong-typed `name`/`path` fields.
    let mut requests = Vec::new();
    for (id, arguments) in (37..).zip([
        "{}",
        "{\"name\":\"demo\",\"path\":\"design.lef\"}",
        "{\"path\":\"design.lef\",\"expectedRevision\":1}",
        "{\"name\":\"demo\",\"expectedRevision\":1}",
        "{\"name\":42,\"path\":\"design.lef\",\"expectedRevision\":1}",
        "{\"name\":\"demo\",\"path\":42,\"expectedRevision\":1}",
        "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":\"1\"}",
        "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":1.5}",
        "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":1.0}",
        "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":-1}",
        "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":true}",
        "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":null}",
    ]) {
        requests.push(tool_call(id, "technology.update", arguments));
    }
    let responses = serve(&server, &requests);
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(
            error_code(response),
            -32602,
            "response {index}: {response:?}"
        );
    }
    // Nothing was written by any rejected call.
    assert_eq!(std::fs::read(&stored_path).unwrap(), before);
    assert_eq!(TechnologyStore::revision(&root, "demo").unwrap(), 1);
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
    // Absolute and `..` paths are invalid parameters for the import input,
    // the update input, and the export output alike.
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
        requests.push(tool_call(
            id,
            "technology.update",
            &format!("{{\"name\":\"demo\",\"path\":\"{path}\",\"expectedRevision\":1}}"),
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
        ("technology.update", "{}"),
        (
            "technology.update",
            "{\"name\":\"demo\",\"path\":\"design.lef\"}",
        ),
        (
            "technology.update",
            "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":-1}",
        ),
        (
            "technology.update",
            "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":1.5}",
        ),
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
fn technology_attached_reads_the_workspace_session_record() {
    let root = technology_project();
    // Store `demo` so an attachment naming it reports exists:true; the
    // tool itself never writes the store or the workspace file.
    TechnologyStore::save_new(&root, "demo", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // No workspace file at all: a successful null attachment (the
    // uniform {attached, exists} shape), not an error.
    let responses = serve(&server, &[tool_call(80, "technology.attached", "{}")]);
    let attached = structured(&responses[0]).clone();
    assert_eq!(attached.get("attached"), Some(&JsonValue::Null));
    assert_eq!(attached.get("exists"), Some(&JsonValue::Bool(false)));

    // Each seeded session file: a stored name reports exists:true, a
    // name with no stored file reports exists:false (still success),
    // and absent/null/blank all load as nothing attached, mirroring
    // the GUI field semantics.
    for (raw, expected_name, expected_exists) in [
        (Some("\"demo\""), Some("demo"), true),
        (Some("\"ghost\""), Some("ghost"), false),
        (Some("null"), None, false),
        (None, None, false),
        (Some("\"\""), None, false),
        (Some("\"  \""), None, false),
    ] {
        let text = workspace_json(raw);
        write_workspace(&root, &text);
        let responses = serve(&server, &[tool_call(81, "technology.attached", "{}")]);
        let attached = structured(&responses[0]).clone();
        match expected_name {
            Some(name) => assert_eq!(
                attached.get("attached").and_then(|value| value.as_str()),
                Some(name),
                "seeded attachedTechnology {raw:?}"
            ),
            None => assert_eq!(
                attached.get("attached"),
                Some(&JsonValue::Null),
                "seeded attachedTechnology {raw:?}"
            ),
        }
        assert_eq!(
            attached.get("exists"),
            Some(&JsonValue::Bool(expected_exists)),
            "seeded attachedTechnology {raw:?}"
        );
        // Read-only: the seeded session file is byte-identical afterwards.
        assert_eq!(
            std::fs::read_to_string(root.join(".icstudio").join("workspace.json")).unwrap(),
            text
        );
    }
}

#[test]
fn technology_attached_names_a_malformed_workspace_file() {
    let root = technology_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // A non-string attachedTechnology is the workspace parser's named
    // error, prefixed with the file path as the GUI loader prefixes it.
    write_workspace(&root, &workspace_json(Some("7")));
    let responses = serve(&server, &[tool_call(82, "technology.attached", "{}")]);
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("attachedTechnology is not a string"),
        "{}",
        error_message(&responses[0])
    );

    // A file that is not JSON at all, and a JSON non-object, are named
    // -32001 failures rather than a silent null attachment.
    for (text, needle) in [
        ("{ broken", "invalid workspace JSON"),
        ("[1, 2]", "workspace is not an object"),
    ] {
        write_workspace(&root, text);
        let responses = serve(&server, &[tool_call(83, "technology.attached", "{}")]);
        assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
        assert!(
            error_message(&responses[0]).contains(needle),
            "{}",
            error_message(&responses[0])
        );
    }
}

#[test]
fn technology_attach_records_the_stored_name_and_preserves_other_session_keys() {
    let root = technology_project();
    TechnologyStore::save_new(&root, "demo", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    write_workspace(&root, &seeded_workspace_json(Some("\"ghost\"")));
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Attach reports the uniform {attached, exists} shape, exists:true
    // because the store validated the name.
    let responses = serve(
        &server,
        &[tool_call(90, "technology.attach", "{\"name\":\"demo\"}")],
    );
    let attached = structured(&responses[0]).clone();
    assert_eq!(
        attached.get("attached").and_then(|value| value.as_str()),
        Some("demo")
    );
    assert_eq!(attached.get("exists"), Some(&JsonValue::Bool(true)));

    // `technology.attached` reads the same record back.
    let responses = serve(&server, &[tool_call(91, "technology.attached", "{}")]);
    assert_eq!(structured(&responses[0]), &attached);

    // Every other seeded session key survived verbatim.
    let text = std::fs::read_to_string(workspace_path(&root)).unwrap();
    let parsed = parse(&text).unwrap();
    assert_eq!(
        parsed
            .get("attachedTechnology")
            .and_then(|value| value.as_str()),
        Some("demo")
    );
    assert_eq!(
        parsed.get("routerOptions"),
        Some(&parse(SEEDED_ROUTER_OPTIONS).unwrap())
    );
    assert_eq!(
        parsed
            .get("displayResourcesPath")
            .and_then(|value| value.as_str()),
        Some("displays/demo.display")
    );
    assert_eq!(
        parsed.get("schemaVersion").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        parsed
            .get("current")
            .and_then(|current| current.get("activity"))
            .and_then(|value| value.as_str()),
        Some("hierarchy")
    );
}

#[test]
fn technology_attach_unknown_name_leaves_the_workspace_file_untouched() {
    let root = technology_project();
    TechnologyStore::save_new(&root, "demo", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    write_workspace(&root, &seeded_workspace_json(Some("\"ghost\"")));
    let before = std::fs::read(workspace_path(&root)).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // The store check runs FIRST: an unknown name is the store's named
    // error and the workspace file is byte-identical.
    let responses = serve(
        &server,
        &[tool_call(92, "technology.attach", "{\"name\":\"missing\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(error_message(&responses[0]), "unknown technology 'missing'");
    assert_eq!(std::fs::read(workspace_path(&root)).unwrap(), before);

    // With no workspace file at all, an unknown attach creates none.
    let bare = technology_project();
    TechnologyStore::save_new(&bare, "demo", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    assert!(!workspace_path(&bare).exists());
    let server = McpServer::new(bare.clone(), Some(bare.clone()));
    let responses = serve(
        &server,
        &[tool_call(93, "technology.attach", "{\"name\":\"missing\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(!workspace_path(&bare).exists());
}

#[test]
fn technology_attach_creates_a_minimal_workspace_session_when_absent() {
    let root = technology_project();
    TechnologyStore::save_new(&root, "demo", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    assert!(!workspace_path(&root).exists());
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[tool_call(94, "technology.attach", "{\"name\":\"demo\"}")],
    );
    let attached = structured(&responses[0]).clone();
    assert_eq!(
        attached.get("attached").and_then(|value| value.as_str()),
        Some("demo")
    );
    assert_eq!(attached.get("exists"), Some(&JsonValue::Bool(true)));

    // The created file is the minimal GUI-shaped session: current
    // schemaVersion, the default Hierarchy `current` layout the GUI
    // parser requires, the always-emitted null session fields, no
    // saved workspaces, and the attached name.
    let text = std::fs::read_to_string(workspace_path(&root)).unwrap();
    let parsed = parse(&text).unwrap();
    assert_eq!(
        parsed.get("schemaVersion").and_then(|value| value.as_i64()),
        Some(1)
    );
    let current = parsed.get("current").expect("current layout");
    assert_eq!(
        current.get("activity").and_then(|value| value.as_str()),
        Some("hierarchy")
    );
    let docks = current
        .get("docks")
        .and_then(|value| value.as_array())
        .unwrap();
    assert_eq!(docks.len(), 3);
    assert_eq!(parsed.get("displayResourcesPath"), Some(&JsonValue::Null));
    assert_eq!(parsed.get("routerOptions"), Some(&JsonValue::Null));
    assert_eq!(
        parsed
            .get("attachedTechnology")
            .and_then(|value| value.as_str()),
        Some("demo")
    );
    match parsed.get("saved") {
        Some(JsonValue::Object(saved)) => assert!(saved.is_empty()),
        other => panic!("saved workspaces: {other:?}"),
    }

    // And `technology.attached` reads the created file back.
    let responses = serve(&server, &[tool_call(95, "technology.attached", "{}")]);
    assert_eq!(structured(&responses[0]), &attached);
}

#[test]
fn technology_detach_clears_to_explicit_null_preserving_other_keys_and_is_idempotent() {
    let root = technology_project();
    TechnologyStore::save_new(&root, "demo", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    write_workspace(&root, &seeded_workspace_json(Some("\"demo\"")));
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(&server, &[tool_call(96, "technology.detach", "{}")]);
    let detached = structured(&responses[0]).clone();
    assert_eq!(detached.get("attached"), Some(&JsonValue::Null));
    assert_eq!(detached.get("exists"), Some(&JsonValue::Bool(false)));

    // The GUI detached representation: the key is present with an
    // explicit null (never omitted), and the other session keys are
    // preserved intact.
    let text = std::fs::read_to_string(workspace_path(&root)).unwrap();
    assert!(text.contains("\"attachedTechnology\": null"), "{text}");
    let parsed = parse(&text).unwrap();
    assert_eq!(parsed.get("attachedTechnology"), Some(&JsonValue::Null));
    assert_eq!(
        parsed.get("routerOptions"),
        Some(&parse(SEEDED_ROUTER_OPTIONS).unwrap())
    );
    assert_eq!(
        parsed
            .get("displayResourcesPath")
            .and_then(|value| value.as_str()),
        Some("displays/demo.display")
    );
    assert_eq!(
        parsed.get("schemaVersion").and_then(|value| value.as_i64()),
        Some(1)
    );

    // Idempotent: a second detach succeeds with the same result and
    // leaves the file byte-identical; `technology.attached` agrees.
    let after_first = std::fs::read(workspace_path(&root)).unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(97, "technology.detach", "{}"),
            tool_call(98, "technology.attached", "{}"),
        ],
    );
    assert_eq!(structured(&responses[0]), &detached);
    assert_eq!(structured(&responses[1]), &detached);
    assert_eq!(std::fs::read(workspace_path(&root)).unwrap(), after_first);
}

#[test]
fn technology_detach_without_a_workspace_file_succeeds_and_creates_none() {
    let root = technology_project();
    assert!(!workspace_path(&root).exists());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(99, "technology.detach", "{}"),
            tool_call(100, "technology.detach", "{}"),
        ],
    );
    for response in &responses {
        let detached = structured(response).clone();
        assert_eq!(detached.get("attached"), Some(&JsonValue::Null));
        assert_eq!(detached.get("exists"), Some(&JsonValue::Bool(false)));
    }
    assert!(!workspace_path(&root).exists());
}

#[test]
fn technology_attach_and_detach_name_a_malformed_workspace_file_and_touch_nothing() {
    let root = technology_project();
    TechnologyStore::save_new(&root, "demo", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    for (text, needle) in [
        ("{ broken", "invalid workspace JSON"),
        ("[1, 2]", "workspace is not an object"),
        (
            workspace_json(Some("7")).as_str(),
            "attachedTechnology is not a string",
        ),
    ] {
        write_workspace(&root, text);
        let before = std::fs::read(workspace_path(&root)).unwrap();
        for (tool, arguments) in [
            ("technology.attach", "{\"name\":\"demo\"}"),
            ("technology.detach", "{}"),
        ] {
            let responses = serve(&server, &[tool_call(101, tool, arguments)]);
            assert_eq!(error_code(&responses[0]), -32001, "{tool}: {responses:?}");
            assert!(
                error_message(&responses[0]).contains(needle),
                "{tool}: {}",
                error_message(&responses[0])
            );
            assert_eq!(std::fs::read(workspace_path(&root)).unwrap(), before);
        }
    }
}

#[test]
fn technology_attach_validates_name_before_the_active_project_check() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            tool_call(110, "technology.attach", "{}"),
            tool_call(111, "technology.attach", "{\"name\":42}"),
            tool_call(112, "technology.attach", "{\"name\":null}"),
            tool_call(113, "technology.attach", "{\"name\":\"demo\"}"),
            tool_call(114, "technology.detach", "{}"),
        ],
    );
    // Missing/wrong-typed `name` is -32602 naming 'name', before -32003.
    for response in &responses[..3] {
        assert_eq!(error_code(response), -32602, "{response:?}");
        assert!(
            error_message(response).contains("'name'"),
            "{}",
            error_message(response)
        );
    }
    // A valid attach (and detach) without an active project is -32003.
    for response in &responses[3..] {
        assert_eq!(error_code(response), -32003, "{response:?}");
    }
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
            tool_call(
                64,
                "technology.update",
                "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":1}",
            ),
            tool_call(71, "technology.attached", "{}"),
            // Parameter validation precedes the active-project check, as
            // in the neighbouring LEF tools.
            tool_call(
                65,
                "technology.import",
                "{\"name\":\"demo\",\"path\":\"../design.lef\"}",
            ),
            tool_call(66, "technology.show", "{}"),
            tool_call(
                67,
                "technology.export",
                "{\"name\":\"demo\",\"output\":\"/tmp/out.lef\"}",
            ),
            tool_call(
                68,
                "technology.update",
                "{\"name\":\"demo\",\"path\":\"../design.lef\",\"expectedRevision\":1}",
            ),
            tool_call(
                69,
                "technology.update",
                "{\"name\":\"demo\",\"path\":\"design.lef\"}",
            ),
            tool_call(
                70,
                "technology.update",
                "{\"name\":\"demo\",\"path\":\"design.lef\",\"expectedRevision\":-1}",
            ),
        ],
    );
    for response in &responses[..6] {
        assert_eq!(error_code(response), -32003, "{response:?}");
    }
    for response in &responses[6..] {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
}

#[test]
fn technology_canonicalize_writes_sibling_refuses_without_force_and_forces() {
    let root = technology_project();
    TechnologyStore::save_new(&root, "demo", &parse_lef(CANONICAL_LEF_FIXTURE).unwrap()).unwrap();
    let lef_path = TechnologyStore::path(&root, "demo").unwrap();
    let sibling = lef_path.with_extension("ictech");
    assert_eq!(
        sibling,
        root.join(".icstudio")
            .join("technology")
            .join("demo.ictech")
    );
    assert!(!sibling.exists(), "no sibling before canonicalize");
    let lef_before = std::fs::read(&lef_path).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Unknown name: the store's named -32001, and nothing written.
    let responses = serve(
        &server,
        &[tool_call(
            120,
            "technology.canonicalize",
            "{\"name\":\"missing\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("unknown technology 'missing'"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        !TechnologyStore::root(&root).join("missing.ictech").exists(),
        "unknown canonicalize wrote a sibling"
    );

    // Canonicalize writes the sibling and reports the MCP summary
    // shape {name, path, layers, forced}; layers counts included
    // layers only (OVERLAP is MASTERSLICE, excluded).
    let responses = serve(
        &server,
        &[tool_call(
            121,
            "technology.canonicalize",
            "{\"name\":\"demo\"}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        reported.get("name").and_then(|value| value.as_str()),
        Some("demo")
    );
    assert_eq!(
        reported.get("path").and_then(|value| value.as_str()),
        Some(sibling.display().to_string().as_str())
    );
    assert_eq!(
        reported.get("layers").and_then(|value| value.as_i64()),
        Some(3)
    );
    assert_eq!(reported.get("forced"), Some(&JsonValue::Bool(false)));

    // The sibling parses via PdkCodec to exactly the canonical
    // conversion of the stored LEF, routing attributes included,
    // and the stored LEF is untouched.
    let text = std::fs::read_to_string(&sibling).expect("read sibling");
    let decoded = icstudio_pdk::PdkCodec::deserialize(&text).expect("decode sibling");
    let stored = TechnologyStore::open(&root, "demo").unwrap();
    let expected =
        icstudio_pdk::Technology::from_lef_technology(&stored.to_technology("demo")).unwrap();
    assert_eq!(decoded, expected);
    assert_eq!(decoded.name(), "demo");
    let layer = |name: &str| {
        decoded
            .layers()
            .values()
            .find(|layer| layer.name == name)
            .unwrap_or_else(|| panic!("layer {name}"))
            .clone()
    };
    let metal1 = layer("metal1");
    assert_eq!(metal1.preferred_direction.as_deref(), Some("VERTICAL"));
    assert_eq!(metal1.width_um, Some(0.20));
    assert_eq!(metal1.spacing_um, Some(0.10));
    assert_eq!(metal1.pitch_um, Some(0.40));
    let metal2 = layer("metal2");
    assert_eq!(metal2.preferred_direction.as_deref(), Some("horizontal"));
    assert_eq!(metal2.width_um, Some(0.30));
    assert_eq!(metal2.spacing_um, Some(0.05));
    assert_eq!(metal2.pitch_um, Some(0.35));
    assert_eq!(std::fs::read(&lef_path).unwrap(), lef_before);

    // A second call without force is refused by name (-32001) and
    // leaves the sibling byte-identical; a wrong-typed `force` is
    // an invalid parameter (-32602) and likewise writes nothing.
    let responses = serve(
        &server,
        &[
            tool_call(122, "technology.canonicalize", "{\"name\":\"demo\"}"),
            tool_call(
                123,
                "technology.canonicalize",
                "{\"name\":\"demo\",\"force\":\"yes\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("canonical technology 'demo' already exists"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32602, "{responses:?}");
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), text);

    // A corrupt existing sibling also refuses without force and is
    // left byte-identical (never silently overwritten).
    std::fs::write(&sibling, "garbage\n").unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            124,
            "technology.canonicalize",
            "{\"name\":\"demo\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("canonical technology 'demo' already exists"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "garbage\n");

    // Change the stored LEF (revision-checked, as technology.update
    // does), then force:true overwrites the corrupt sibling with
    // the new canonical bytes and reports forced:true.
    let revision = TechnologyStore::revision(&root, "demo").unwrap();
    TechnologyStore::save_at(&root, "demo", revision, &parse_lef(OTHER_LEF).unwrap()).unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            125,
            "technology.canonicalize",
            "{\"name\":\"demo\",\"force\":true}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(reported.get("forced"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        reported.get("layers").and_then(|value| value.as_i64()),
        Some(1)
    );
    let forced_text = std::fs::read_to_string(&sibling).unwrap();
    assert_ne!(forced_text, "garbage\n");
    assert_ne!(forced_text, text);
    let redecoded =
        icstudio_pdk::PdkCodec::deserialize(&forced_text).expect("decode forced sibling");
    let stored = TechnologyStore::open(&root, "demo").unwrap();
    let expected =
        icstudio_pdk::Technology::from_lef_technology(&stored.to_technology("demo")).unwrap();
    assert_eq!(redecoded, expected);
}

#[test]
fn technology_canonicalize_validates_parameters_before_the_active_project_check() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            tool_call(130, "technology.canonicalize", "{}"),
            tool_call(131, "technology.canonicalize", "{\"name\":42}"),
            tool_call(
                132,
                "technology.canonicalize",
                "{\"name\":\"demo\",\"force\":\"yes\"}",
            ),
            tool_call(133, "technology.canonicalize", "{\"name\":\"demo\"}"),
        ],
    );
    // Missing/wrong-typed `name` and wrong-typed `force` are -32602,
    // before the active-project requirement.
    for response in &responses[..3] {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    // A valid call without an active project is -32003.
    assert_eq!(error_code(&responses[3]), -32003, "{responses:?}");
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

    // attached mirrors show's annotations exactly (read-only, not
    // destructive, idempotent, closed-world), takes no arguments, and
    // its description carries the workspace-session bound: a session
    // record only, no per-library/cell attachment, no engine use.
    let attached = find("technology.attached");
    assert_eq!(
        attached.get("annotations").unwrap(),
        show.get("annotations").unwrap()
    );
    assert_eq!(required(attached), Vec::<String>::new());
    assert_eq!(
        attached
            .get("inputSchema")
            .unwrap()
            .get("additionalProperties"),
        Some(&JsonValue::Bool(false))
    );
    let description = attached
        .get("description")
        .and_then(|value| value.as_str())
        .expect("attached description");
    for needle in [
        "workspace session",
        "NOT a per-library or per-cell attachment",
        "no engine or library consumes it",
    ] {
        assert!(description.contains(needle), "{description}");
    }

    // import/update/export write, so they are honestly not read-only (and
    // join the parity mutating-tool inventory), but none is annotated
    // destructive: import is create-only, update is revision-checked, and
    // export truncates/replaces its destination like `lef.emit`.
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

    // update mirrors import's annotations (not read-only, not
    // destructive, not idempotent: a retry after a successful update
    // conflicts on the bumped revision) and requires the expected
    // revision guard alongside `name` and `path`.
    let update = find("technology.update");
    let annotations = update.get("annotations").unwrap();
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
    assert_eq!(required(update), ["name", "path", "expectedRevision"]);

    // attach/detach are the mutating writers of the workspace-session
    // record `technology.attached` reads, so they mirror import's
    // annotations exactly (not read-only, not destructive, not
    // idempotent, closed-world) and join the parity mutating-tool
    // inventory. Their descriptions carry the session bound and the
    // one consumer: the `layout.import` DEF fallback, where an
    // explicit `lef` wins and `oasis|gds` never consults the record.
    let attach = find("technology.attach");
    assert_eq!(
        attach.get("annotations").unwrap(),
        import.get("annotations").unwrap()
    );
    assert_eq!(required(attach), ["name"]);
    let attach_description = attach
        .get("description")
        .and_then(|value| value.as_str())
        .expect("attach description");
    for needle in [
        "workspace session",
        "NOT a per-library or per-cell attachment",
        "layout.import DEF import",
        "an explicit lef wins",
        "oasis|gds import never consults it",
    ] {
        assert!(attach_description.contains(needle), "{attach_description}");
    }

    let detach = find("technology.detach");
    assert_eq!(
        detach.get("annotations").unwrap(),
        import.get("annotations").unwrap()
    );
    assert_eq!(required(detach), Vec::<String>::new());
    assert_eq!(
        detach
            .get("inputSchema")
            .unwrap()
            .get("additionalProperties"),
        Some(&JsonValue::Bool(false))
    );
    let detach_description = detach
        .get("description")
        .and_then(|value| value.as_str())
        .expect("detach description");
    for needle in [
        "explicit null",
        "Idempotent",
        "workspace session",
        "NOT a per-library or per-cell attachment",
        "layout.import DEF import",
        "an explicit lef wins",
        "oasis|gds import never consults it",
    ] {
        assert!(detach_description.contains(needle), "{detach_description}");
    }

    // canonicalize is a mutating writer (the `.ictech` sibling), so
    // it mirrors import's annotations exactly -- readOnlyHint:false
    // above all, joining the parity mutating inventory -- and
    // requires only `name` (`force` optional). Its description
    // carries the honest routing bound: the sibling only makes the
    // canonical rung available, a stored `.lef` still wins, and the
    // `.lef` is never deleted or moved by the tool.
    let canonicalize = find("technology.canonicalize");
    assert_eq!(
        canonicalize.get("annotations").unwrap(),
        import.get("annotations").unwrap()
    );
    assert_eq!(
        canonicalize.get("annotations").unwrap().get("readOnlyHint"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(required(canonicalize), ["name"]);
    let canonicalize_description = canonicalize
        .get("description")
        .and_then(|value| value.as_str())
        .expect("canonicalize description");
    for needle in [
        "<name>.ictech",
        "only makes the canonical rung available",
        "a stored .lef still wins whenever present",
        "never deleted or moved",
        "force:true",
    ] {
        assert!(
            canonicalize_description.contains(needle),
            "{canonicalize_description}"
        );
    }
}
