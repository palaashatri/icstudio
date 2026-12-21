//! Library/cell/view manager MCP surface: `project.copyLibrary`,
//! `project.renameLibrary`, `project.deleteLibrary`, `project.copyCell`,
//! `project.renameCell`, `project.deleteCell`, `project.copyView`,
//! `project.renameView`, and `project.deleteView` over
//! [`icstudio_command::TransactionalProjectService::commit_manager_operation`]
//! (the same revision-checked service path as the CLI project mutations,
//! including the view-links and library-technology registry fix-ups),
//! plus the per-library technology tools `library.attachTechnology`,
//! `library.detachTechnology`, and `library.attachedTechnology` over
//! the [`icstudio_project::LibraryTechnologies`] registry.

use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use icstudio_command::{
    AddCell, AddLibrary, AddView, CommitFailpoint, ProjectCommand, TransactionalProjectService,
    project_commit_lock,
};
use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{
    LibraryTechnologies, LinkKind, ObjectId, ProjectStore, TechnologyStore, ViewLink, ViewLinks,
    parse_lef,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-library-{}-{}",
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

const LEF_FIXTURE: &str = "LAYER m1\n  TYPE ROUTING ;\n  WIDTH 0.1 ;\nEND m1\n";

fn commit_one(root: &std::path::Path, command: Box<dyn ProjectCommand>) {
    let mut service = TransactionalProjectService::open(root).unwrap();
    let expected = service.snapshot().revision;
    service
        .commit(
            expected,
            &format!("test-{}", expected.0),
            "test",
            &[command],
            CommitFailpoint::None,
        )
        .unwrap();
}

fn current_revision(root: &std::path::Path) -> u64 {
    TransactionalProjectService::open(root)
        .unwrap()
        .snapshot()
        .revision
        .0
}

/// A project with libraries `analog` (cells `inv` with one schematic
/// view and empty `amp`) and empty `digital`, a view link on
/// `analog/inv/schematic`, a stored technology `demo`, and a
/// library-technology assignment `analog -> demo`. Built through the
/// transactional service commands, the CLI-pattern fixture path.
fn manager_project() -> PathBuf {
    let root = unique_temp();
    TransactionalProjectService::create(
        &root,
        "library-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    commit_one(
        &root,
        Box::new(AddLibrary {
            name: "analog".into(),
        }),
    );
    commit_one(
        &root,
        Box::new(AddCell {
            library: "analog".into(),
            name: "inv".into(),
        }),
    );
    commit_one(
        &root,
        Box::new(AddView {
            library: "analog".into(),
            cell: "inv".into(),
            name: "schematic".into(),
            kind: "schematic".into(),
        }),
    );
    commit_one(
        &root,
        Box::new(AddCell {
            library: "analog".into(),
            name: "amp".into(),
        }),
    );
    commit_one(
        &root,
        Box::new(AddLibrary {
            name: "digital".into(),
        }),
    );

    let snapshot = TransactionalProjectService::open(&root).unwrap().snapshot();
    let mut links = ViewLinks::new();
    links
        .link(
            &snapshot,
            "analog",
            "inv",
            "schematic",
            ViewLink::new(LinkKind::Schematic, "inv").unwrap(),
        )
        .unwrap();
    links.save_to(&root).unwrap();

    TechnologyStore::save_new(&root, "demo", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    let mut registry = LibraryTechnologies::load(&root).unwrap();
    registry.set("analog", "demo").unwrap();
    registry.save_to(&root).unwrap();
    root
}

/// Bytes of the authoritative snapshot and both registries, for
/// nothing-written byte comparisons.
fn project_bytes(root: &std::path::Path) -> [Vec<u8>; 3] {
    [
        std::fs::read(ProjectStore::snapshot_path(root)).unwrap(),
        std::fs::read(ViewLinks::file_path(root)).unwrap(),
        std::fs::read(LibraryTechnologies::file_path(root)).unwrap(),
    ]
}

fn snapshot_view_names(root: &std::path::Path, library: &str, cell: &str) -> Vec<String> {
    let snapshot = TransactionalProjectService::open(root).unwrap().snapshot();
    snapshot
        .libraries
        .get(library)
        .and_then(|library| library.cells.get(cell))
        .map(|cell| cell.views.keys().cloned().collect())
        .unwrap_or_default()
}

fn snapshot_libraries(root: &std::path::Path) -> Vec<String> {
    TransactionalProjectService::open(root)
        .unwrap()
        .snapshot()
        .libraries
        .keys()
        .cloned()
        .collect()
}

#[test]
fn rename_library_rekeys_view_links_and_technology_assignment() {
    let root = manager_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let revision = current_revision(&root);

    let responses = serve(
        &server,
        &[tool_call(
            1,
            "project.renameLibrary",
            &format!(
                "{{\"oldName\":\"analog\",\"newName\":\"mixedsignal\",\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    // The post-commit project summary: same project, revision bumped
    // by exactly one, hierarchy counts unchanged by a rename.
    let summary = structured(&responses[0]).clone();
    assert_eq!(
        summary.get("revision").and_then(|value| value.as_i64()),
        Some((revision + 1) as i64)
    );
    assert_eq!(
        summary.get("libraries").and_then(|value| value.as_i64()),
        Some(2)
    );
    assert_eq!(
        summary.get("cells").and_then(|value| value.as_i64()),
        Some(2)
    );
    assert_eq!(
        summary.get("views").and_then(|value| value.as_i64()),
        Some(1)
    );

    assert_eq!(snapshot_libraries(&root), ["digital", "mixedsignal"]);
    // The CLI-equivalent store read: the view link moved with the
    // library, and the library-technology assignment did too.
    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(
        links.get("analog", "inv", "schematic"),
        None,
        "the old library key must not survive the rename"
    );
    let moved = links
        .get("mixedsignal", "inv", "schematic")
        .expect("link rekeyed to the new library");
    assert_eq!(moved.kind, LinkKind::Schematic);
    assert_eq!(moved.name, "inv");
    let registry = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(registry.get("analog"), None);
    assert_eq!(registry.get("mixedsignal"), Some("demo"));
}

#[test]
fn copy_rename_and_delete_cells_and_libraries_end_to_end() {
    let root = manager_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Copy a library: ids re-derived, view link and technology
    // assignment duplicated under the new name.
    let revision = current_revision(&root);
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "project.copyLibrary",
            &format!(
                "{{\"source\":\"analog\",\"newName\":\"analog_copy\",\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    let summary = structured(&responses[0]).clone();
    assert_eq!(
        summary.get("revision").and_then(|value| value.as_i64()),
        Some((revision + 1) as i64)
    );
    assert_eq!(
        summary.get("libraries").and_then(|value| value.as_i64()),
        Some(3)
    );
    assert_eq!(
        summary.get("cells").and_then(|value| value.as_i64()),
        Some(4)
    );
    assert_eq!(
        summary.get("views").and_then(|value| value.as_i64()),
        Some(2)
    );
    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(
        links
            .get("analog_copy", "inv", "schematic")
            .map(|link| link.name.as_str()),
        Some("inv")
    );
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog_copy"),
        Some("demo")
    );

    // Copy a cell into another library, then within the same library
    // (newLibrary omitted defaults to the source library).
    let revision = current_revision(&root);
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "project.copyCell",
            &format!(
                "{{\"library\":\"analog\",\"cell\":\"inv\",\"newCell\":\"inv2\",\"newLibrary\":\"digital\",\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let revision = current_revision(&root);
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "project.copyCell",
            &format!(
                "{{\"library\":\"analog\",\"cell\":\"amp\",\"newCell\":\"amp_copy\",\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(
        links
            .get("digital", "inv2", "schematic")
            .map(|link| link.name.as_str()),
        Some("inv")
    );

    // Rename a cell: view links follow.
    let revision = current_revision(&root);
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "project.renameCell",
            &format!(
                "{{\"library\":\"analog\",\"oldName\":\"inv\",\"newName\":\"inverter\",\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(links.get("analog", "inv", "schematic"), None);
    assert!(links.get("analog", "inverter", "schematic").is_some());

    // Delete-cell and delete-library refusals name the exact counts
    // and write nothing (revision unchanged).
    let revision = current_revision(&root);
    let responses = serve(
        &server,
        &[
            tool_call(
                5,
                "project.deleteCell",
                &format!(
                    "{{\"library\":\"analog\",\"cell\":\"inverter\",\"expectedRevision\":{revision}}}"
                ),
            ),
            tool_call(
                6,
                "project.deleteLibrary",
                &format!("{{\"name\":\"analog\",\"expectedRevision\":{revision}}}"),
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(
        error_message(&responses[0]),
        "cannot delete cell 'analog/inverter': 1 views (use cascade)"
    );
    assert_eq!(error_code(&responses[1]), -32001, "{responses:?}");
    // analog holds inverter, amp, amp_copy at this point.
    assert_eq!(
        error_message(&responses[1]),
        "cannot delete library 'analog': 3 cells (use cascade)"
    );
    assert_eq!(current_revision(&root), revision);

    // Cascade deletes commit and drop the affected view links and
    // the library-technology assignment.
    let responses = serve(
        &server,
        &[tool_call(
            7,
            "project.deleteCell",
            &format!(
                "{{\"library\":\"analog\",\"cell\":\"inverter\",\"cascade\":true,\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    assert_eq!(
        ViewLinks::load(&root)
            .unwrap()
            .get("analog", "inverter", "schematic"),
        None
    );

    let revision = current_revision(&root);
    let responses = serve(
        &server,
        &[tool_call(
            8,
            "project.deleteLibrary",
            &format!("{{\"name\":\"analog\",\"cascade\":true,\"expectedRevision\":{revision}}}"),
        )],
    );
    let summary = structured(&responses[0]).clone();
    assert_eq!(
        summary.get("revision").and_then(|value| value.as_i64()),
        Some((revision + 1) as i64)
    );
    assert_eq!(snapshot_libraries(&root), ["analog_copy", "digital"]);
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog"),
        None
    );
    assert!(
        ViewLinks::load(&root)
            .unwrap()
            .links()
            .keys()
            .all(|key| key.0 != "analog")
    );
}

#[test]
fn rename_view_rekeys_view_link() {
    let root = manager_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let revision = current_revision(&root);

    let responses = serve(
        &server,
        &[tool_call(
            1,
            "project.renameView",
            &format!(
                "{{\"library\":\"analog\",\"cell\":\"inv\",\"oldName\":\"schematic\",\"newName\":\"sch\",\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    let summary = structured(&responses[0]).clone();
    assert_eq!(
        summary.get("revision").and_then(|value| value.as_i64()),
        Some((revision + 1) as i64)
    );
    assert_eq!(
        summary.get("views").and_then(|value| value.as_i64()),
        Some(1)
    );
    assert_eq!(
        snapshot_view_names(&root, "analog", "inv"),
        ["sch"],
        "the view is rekeyed under the new name"
    );
    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(links.get("analog", "inv", "schematic"), None);
    let moved = links
        .get("analog", "inv", "sch")
        .expect("link rekeyed to the new view");
    assert_eq!(moved.kind, LinkKind::Schematic);
    assert_eq!(moved.name, "inv");
}

#[test]
fn copy_view_same_cell_and_cross_cell_library_duplicates_link() {
    let root = manager_project();
    // A destination cell in the other library, via the fixture path.
    commit_one(
        &root,
        Box::new(AddCell {
            library: "digital".into(),
            name: "nand".into(),
        }),
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Same cell (newLibrary/newCell omitted default to the source):
    // the view is duplicated and its link follows.
    let revision = current_revision(&root);
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "project.copyView",
            &format!(
                "{{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"schematic\",\"newName\":\"sch\",\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    let summary = structured(&responses[0]).clone();
    assert_eq!(
        summary.get("revision").and_then(|value| value.as_i64()),
        Some((revision + 1) as i64)
    );
    assert_eq!(
        summary.get("views").and_then(|value| value.as_i64()),
        Some(2)
    );
    assert_eq!(
        snapshot_view_names(&root, "analog", "inv"),
        ["sch", "schematic"]
    );
    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(
        links
            .get("analog", "inv", "schematic")
            .map(|link| link.name.as_str()),
        Some("inv")
    );
    assert_eq!(
        links
            .get("analog", "inv", "sch")
            .map(|link| link.name.as_str()),
        Some("inv")
    );

    // Cross library/cell: newLibrary and newCell address the
    // destination, and the link is duplicated there too.
    let revision = current_revision(&root);
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "project.copyView",
            &format!(
                "{{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"schematic\",\"newName\":\"schematic_copy\",\"newLibrary\":\"digital\",\"newCell\":\"nand\",\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    let summary = structured(&responses[0]).clone();
    assert_eq!(
        summary.get("views").and_then(|value| value.as_i64()),
        Some(3)
    );
    assert_eq!(
        snapshot_view_names(&root, "digital", "nand"),
        ["schematic_copy"]
    );
    let links = ViewLinks::load(&root).unwrap();
    assert_eq!(
        links
            .get("digital", "nand", "schematic_copy")
            .map(|link| link.name.as_str()),
        Some("inv")
    );
    assert!(
        links.get("analog", "inv", "schematic").is_some(),
        "the source link survives a copy"
    );
}

#[test]
fn delete_view_drops_view_and_link_without_cascade() {
    let root = manager_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let revision = current_revision(&root);

    // No cascade argument: views are leaves.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "project.deleteView",
            &format!(
                "{{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"schematic\",\"expectedRevision\":{revision}}}"
            ),
        )],
    );
    let summary = structured(&responses[0]).clone();
    assert_eq!(
        summary.get("revision").and_then(|value| value.as_i64()),
        Some((revision + 1) as i64)
    );
    assert_eq!(
        summary.get("views").and_then(|value| value.as_i64()),
        Some(0)
    );
    assert!(
        snapshot_view_names(&root, "analog", "inv").is_empty(),
        "the view is gone from the snapshot"
    );
    // The emptied cell remains.
    let snapshot = TransactionalProjectService::open(&root).unwrap().snapshot();
    assert!(snapshot.libraries["analog"].cells.contains_key("inv"));
    assert_eq!(
        ViewLinks::load(&root)
            .unwrap()
            .get("analog", "inv", "schematic"),
        None,
        "the view link is dropped with the view"
    );
}

#[test]
fn view_manager_stale_revision_and_unknowns_write_nothing() {
    let root = manager_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let before = project_bytes(&root);
    let revision = current_revision(&root);
    let stale = revision + 7;

    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "project.renameView",
                &format!(
                    "{{\"library\":\"analog\",\"cell\":\"inv\",\"oldName\":\"schematic\",\"newName\":\"sch\",\"expectedRevision\":{stale}}}"
                ),
            ),
            tool_call(
                2,
                "project.deleteView",
                &format!(
                    "{{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"nope\",\"expectedRevision\":{revision}}}"
                ),
            ),
            tool_call(
                3,
                "project.renameView",
                &format!(
                    "{{\"library\":\"analog\",\"cell\":\"inv\",\"oldName\":\"nope\",\"newName\":\"sch\",\"expectedRevision\":{revision}}}"
                ),
            ),
            tool_call(
                4,
                "project.copyView",
                &format!(
                    "{{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"nope\",\"newName\":\"sch\",\"expectedRevision\":{revision}}}"
                ),
            ),
            tool_call(
                5,
                "project.copyView",
                &format!(
                    "{{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"schematic\",\"newName\":\"sch\",\"newCell\":\"nope\",\"expectedRevision\":{revision}}}"
                ),
            ),
            tool_call(
                6,
                "project.renameView",
                &format!(
                    "{{\"library\":\"analog\",\"cell\":\"inv\",\"oldName\":\"schematic\",\"newName\":\"schematic\",\"expectedRevision\":{revision}}}"
                ),
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32004, "{responses:?}");
    for response in &responses[1..] {
        assert_eq!(error_code(response), -32001, "{response:?}");
    }
    assert_eq!(
        error_message(&responses[0]),
        format!("revision conflict: expected {stale}, current {revision}")
    );
    for response in &responses[1..4] {
        assert_eq!(
            error_message(response),
            "view 'analog/inv/nope' does not exist"
        );
    }
    assert_eq!(
        error_message(&responses[4]),
        "cell 'analog/nope' does not exist"
    );
    assert_eq!(
        error_message(&responses[5]),
        "view 'analog/inv/schematic' already exists"
    );
    // Snapshot and both registries are byte-identical afterwards.
    assert_eq!(project_bytes(&root), before);
}

#[test]
fn view_manager_bad_args_are_32602_before_no_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            tool_call(1, "project.copyView", "{}"),
            tool_call(
                2,
                "project.renameView",
                "{\"library\":42,\"cell\":\"inv\",\"oldName\":\"schematic\",\"newName\":\"sch\",\"expectedRevision\":1}",
            ),
            tool_call(
                3,
                "project.deleteView",
                "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"schematic\",\"expectedRevision\":\"1\"}",
            ),
            tool_call(
                4,
                "project.copyView",
                "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"schematic\",\"newName\":\"sch\",\"newLibrary\":42,\"expectedRevision\":1}",
            ),
            tool_call(
                5,
                "project.copyView",
                "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"schematic\",\"newName\":\"sch\",\"newCell\":true,\"expectedRevision\":1}",
            ),
            // Valid arguments without an active project are -32003.
            tool_call(
                6,
                "project.renameView",
                "{\"library\":\"analog\",\"cell\":\"inv\",\"oldName\":\"schematic\",\"newName\":\"sch\",\"expectedRevision\":1}",
            ),
            tool_call(
                7,
                "project.deleteView",
                "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"schematic\",\"expectedRevision\":1}",
            ),
            tool_call(
                8,
                "project.copyView",
                "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"schematic\",\"newName\":\"sch\",\"expectedRevision\":1}",
            ),
        ],
    );
    for response in &responses[..5] {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    assert!(
        error_message(&responses[3]).contains("'newLibrary'"),
        "bad newLibrary type names the field: {:?}",
        responses[3]
    );
    assert!(
        error_message(&responses[4]).contains("'newCell'"),
        "bad newCell type names the field: {:?}",
        responses[4]
    );
    for response in &responses[5..] {
        assert_eq!(error_code(response), -32003, "{response:?}");
    }
}

#[test]
fn stale_manager_revision_conflicts_and_writes_nothing() {
    let root = manager_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let before = project_bytes(&root);
    let revision = current_revision(&root);
    let stale = revision + 7;

    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "project.renameLibrary",
                &format!(
                    "{{\"oldName\":\"analog\",\"newName\":\"mixedsignal\",\"expectedRevision\":{stale}}}"
                ),
            ),
            // An unknown source at the correct revision is likewise a
            // named -32001 with the project model's wording.
            tool_call(
                2,
                "project.copyLibrary",
                &format!(
                    "{{\"source\":\"nope\",\"newName\":\"copy\",\"expectedRevision\":{revision}}}"
                ),
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32004, "{responses:?}");
    assert_eq!(
        error_message(&responses[0]),
        format!("revision conflict: expected {stale}, current {revision}")
    );
    assert_eq!(error_code(&responses[1]), -32001, "{responses:?}");
    assert_eq!(
        error_message(&responses[1]),
        "library 'nope' does not exist"
    );
    // Snapshot and both registries are byte-identical afterwards.
    assert_eq!(project_bytes(&root), before);
}

#[test]
fn manager_and_library_bad_args_are_32602_before_no_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            // Manager family: missing/wrong-typed fields, including a
            // wrong-typed cascade and a float revision.
            tool_call(1, "project.copyLibrary", "{}"),
            tool_call(
                2,
                "project.deleteCell",
                "{\"library\":\"analog\",\"cell\":\"inv\",\"expectedRevision\":\"1\"}",
            ),
            tool_call(
                3,
                "project.deleteLibrary",
                "{\"name\":\"analog\",\"expectedRevision\":1,\"cascade\":\"yes\"}",
            ),
            tool_call(
                4,
                "project.renameCell",
                "{\"library\":\"analog\",\"oldName\":\"inv\",\"newName\":\"inverter\",\"expectedRevision\":1.5}",
            ),
            // Library-technology family: missing/wrong-typed fields.
            tool_call(5, "library.attachTechnology", "{}"),
            tool_call(6, "library.attachTechnology", "{\"library\":\"analog\"}"),
            tool_call(7, "library.attachedTechnology", "{\"library\":42}"),
            tool_call(8, "library.detachTechnology", "{}"),
            // Valid arguments without an active project are -32003.
            tool_call(
                9,
                "project.copyLibrary",
                "{\"source\":\"analog\",\"newName\":\"copy\",\"expectedRevision\":1}",
            ),
            tool_call(
                10,
                "library.attachTechnology",
                "{\"library\":\"analog\",\"name\":\"demo\"}",
            ),
            tool_call(11, "library.attachedTechnology", "{\"library\":\"analog\"}"),
        ],
    );
    for response in &responses[..8] {
        assert_eq!(error_code(response), -32602, "{response:?}");
    }
    assert!(error_message(&responses[4]).contains("'library'"));
    assert!(error_message(&responses[5]).contains("'name'"));
    for response in &responses[8..] {
        assert_eq!(error_code(response), -32003, "{response:?}");
    }
}

#[test]
fn library_attach_detach_attached_round_trip_and_unknowns_leave_registry_untouched() {
    let root = manager_project();
    TechnologyStore::save_new(&root, "other", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let registry_path = LibraryTechnologies::file_path(&root);

    // The fixture assignment reads back through attachedTechnology.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "library.attachedTechnology",
            "{\"library\":\"analog\"}",
        )],
    );
    let attached = structured(&responses[0]).clone();
    assert_eq!(
        attached.get("library").and_then(|value| value.as_str()),
        Some("analog")
    );
    assert_eq!(
        attached.get("technology").and_then(|value| value.as_str()),
        Some("demo")
    );
    assert_eq!(attached.get("exists"), Some(&JsonValue::Bool(true)));

    // Detach clears to null; a second detach is an idempotent success
    // that leaves the registry file byte-identical.
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "library.detachTechnology",
            "{\"library\":\"analog\"}",
        )],
    );
    let detached = structured(&responses[0]).clone();
    assert_eq!(
        detached.get("library").and_then(|value| value.as_str()),
        Some("analog")
    );
    assert_eq!(detached.get("technology"), Some(&JsonValue::Null));
    let after_detach = std::fs::read(&registry_path).unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(3, "library.detachTechnology", "{\"library\":\"analog\"}"),
            tool_call(4, "library.attachedTechnology", "{\"library\":\"analog\"}"),
        ],
    );
    assert_eq!(structured(&responses[0]), &detached);
    let unattached = structured(&responses[1]).clone();
    assert_eq!(unattached.get("technology"), Some(&JsonValue::Null));
    assert_eq!(unattached.get("exists"), Some(&JsonValue::Bool(false)));
    assert_eq!(std::fs::read(&registry_path).unwrap(), after_detach);

    // Attach reports {library,technology} and reads back; attaching a
    // second technology replaces the assignment.
    let responses = serve(
        &server,
        &[tool_call(
            5,
            "library.attachTechnology",
            "{\"library\":\"analog\",\"name\":\"demo\"}",
        )],
    );
    let attached_now = structured(&responses[0]).clone();
    assert_eq!(
        attached_now
            .get("technology")
            .and_then(|value| value.as_str()),
        Some("demo")
    );
    let responses = serve(
        &server,
        &[tool_call(
            6,
            "library.attachTechnology",
            "{\"library\":\"analog\",\"name\":\"other\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("technology")
            .and_then(|value| value.as_str()),
        Some("other")
    );
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog"),
        Some("other")
    );

    // Unknown technology and unknown library are named -32001s that
    // leave the registry byte-identical; the library check runs first.
    let before = std::fs::read(&registry_path).unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                7,
                "library.attachTechnology",
                "{\"library\":\"analog\",\"name\":\"missing\"}",
            ),
            tool_call(
                8,
                "library.attachTechnology",
                "{\"library\":\"nope\",\"name\":\"demo\"}",
            ),
            tool_call(
                9,
                "library.attachTechnology",
                "{\"library\":\"nope\",\"name\":\"missing\"}",
            ),
            tool_call(10, "library.detachTechnology", "{\"library\":\"nope\"}"),
            tool_call(11, "library.attachedTechnology", "{\"library\":\"nope\"}"),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32001, "{response:?}");
    }
    assert_eq!(error_message(&responses[0]), "unknown technology 'missing'");
    assert_eq!(
        error_message(&responses[1]),
        "library 'nope' does not exist"
    );
    assert_eq!(
        error_message(&responses[2]),
        "library 'nope' does not exist"
    );
    assert_eq!(
        error_message(&responses[3]),
        "library 'nope' does not exist"
    );
    assert_eq!(
        error_message(&responses[4]),
        "library 'nope' does not exist"
    );
    assert_eq!(std::fs::read(&registry_path).unwrap(), before);

    // An assignment naming a technology no longer in the store still
    // reads back, with exists:false.
    let mut registry = LibraryTechnologies::load(&root).unwrap();
    registry.set("digital", "ghost").unwrap();
    registry.save_to(&root).unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            12,
            "library.attachedTechnology",
            "{\"library\":\"digital\"}",
        )],
    );
    let ghost = structured(&responses[0]).clone();
    assert_eq!(
        ghost.get("technology").and_then(|value| value.as_str()),
        Some("ghost")
    );
    assert_eq!(ghost.get("exists"), Some(&JsonValue::Bool(false)));
}

#[test]
fn library_detach_and_attached_without_a_registry_file_write_nothing() {
    let root = manager_project();
    let registry_path = LibraryTechnologies::file_path(&root);
    std::fs::remove_file(&registry_path).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // No assignment and no registry file: attachedTechnology reads
    // the empty registry, and the idempotent detach succeeds without
    // creating one.
    let responses = serve(
        &server,
        &[
            tool_call(1, "library.attachedTechnology", "{\"library\":\"digital\"}"),
            tool_call(2, "library.detachTechnology", "{\"library\":\"digital\"}"),
        ],
    );
    let attached = structured(&responses[0]).clone();
    assert_eq!(attached.get("technology"), Some(&JsonValue::Null));
    assert_eq!(attached.get("exists"), Some(&JsonValue::Bool(false)));
    let detached = structured(&responses[1]).clone();
    assert_eq!(
        detached.get("library").and_then(|value| value.as_str()),
        Some("digital")
    );
    assert_eq!(detached.get("technology"), Some(&JsonValue::Null));
    assert!(
        !registry_path.exists(),
        "read-only and idempotent no-op calls create no registry file"
    );
}

#[test]
fn tools_list_advertises_the_twelve_new_tools_with_honest_annotations() {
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
    let mut mutating: Vec<&str> = tools
        .iter()
        .filter(|tool| {
            tool.get("annotations")
                .and_then(|annotations| annotations.get("readOnlyHint"))
                == Some(&JsonValue::Bool(false))
        })
        .filter_map(|tool| tool.get("name"))
        .filter_map(JsonValue::as_str)
        .collect();
    mutating.sort();
    assert_eq!(mutating.len(), 47);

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
    let annotations = |tool: &JsonValue| {
        let annotations = tool.get("annotations").unwrap();
        (
            annotations.get("readOnlyHint").cloned(),
            annotations.get("destructiveHint").cloned(),
            annotations.get("idempotentHint").cloned(),
            annotations.get("openWorldHint").cloned(),
        )
    };
    let bool = JsonValue::Bool;

    // Manager copies are plain mutating writes; renames and deletes
    // carry the destructive tuple.
    let copy_library = find("project.copyLibrary");
    assert_eq!(
        annotations(copy_library),
        (
            Some(bool(false)),
            Some(bool(false)),
            Some(bool(false)),
            Some(bool(false))
        )
    );
    assert_eq!(
        required(copy_library),
        ["source", "newName", "expectedRevision"]
    );

    for name in [
        "project.renameLibrary",
        "project.deleteLibrary",
        "project.renameCell",
        "project.deleteCell",
        "project.renameView",
        "project.deleteView",
    ] {
        assert_eq!(
            annotations(find(name)),
            (
                Some(bool(false)),
                Some(bool(true)),
                Some(bool(false)),
                Some(bool(false))
            ),
            "{name}"
        );
    }
    assert_eq!(
        required(find("project.renameLibrary")),
        ["oldName", "newName", "expectedRevision"]
    );
    assert_eq!(
        required(find("project.deleteLibrary")),
        ["name", "expectedRevision"]
    );
    assert_eq!(
        required(find("project.copyCell")),
        ["library", "cell", "newCell", "expectedRevision"]
    );
    assert_eq!(
        annotations(find("project.copyCell")),
        (
            Some(bool(false)),
            Some(bool(false)),
            Some(bool(false)),
            Some(bool(false))
        )
    );
    assert_eq!(
        required(find("project.renameCell")),
        ["library", "oldName", "newName", "expectedRevision"]
    );
    assert_eq!(
        required(find("project.deleteCell")),
        ["library", "cell", "expectedRevision"]
    );
    assert_eq!(
        required(find("project.copyView")),
        ["library", "cell", "name", "newName", "expectedRevision"]
    );
    assert_eq!(
        annotations(find("project.copyView")),
        (
            Some(bool(false)),
            Some(bool(false)),
            Some(bool(false)),
            Some(bool(false))
        )
    );
    assert_eq!(
        required(find("project.renameView")),
        ["library", "cell", "oldName", "newName", "expectedRevision"]
    );
    assert_eq!(
        required(find("project.deleteView")),
        ["library", "cell", "name", "expectedRevision"]
    );
    // copyView's destinations are optional (defaulting to the
    // source library/cell), and deleteView has no cascade property:
    // views are leaves.
    let copy_view = find("project.copyView");
    let copy_properties = copy_view
        .get("inputSchema")
        .and_then(|schema| schema.get("properties"))
        .expect("copyView inputSchema properties");
    for field in ["newLibrary", "newCell"] {
        assert!(
            copy_properties.get(field).is_some(),
            "copyView advertises {field}"
        );
        assert!(
            !required(copy_view).iter().any(|name| name == field),
            "copyView must not require {field}"
        );
    }
    let delete_view = find("project.deleteView");
    let view_properties = delete_view
        .get("inputSchema")
        .and_then(|schema| schema.get("properties"))
        .expect("deleteView inputSchema properties");
    assert!(
        view_properties.get("cascade").is_none(),
        "deleteView advertises no cascade property"
    );

    // Library-technology tools: attach is a plain write, detach is
    // mutating but idempotent, attachedTechnology is read-only.
    let attach = find("library.attachTechnology");
    assert_eq!(
        annotations(attach),
        (
            Some(bool(false)),
            Some(bool(false)),
            Some(bool(false)),
            Some(bool(false))
        )
    );
    assert_eq!(required(attach), ["library", "name"]);
    let detach = find("library.detachTechnology");
    assert_eq!(
        annotations(detach),
        (
            Some(bool(false)),
            Some(bool(false)),
            Some(bool(true)),
            Some(bool(false))
        )
    );
    assert_eq!(required(detach), ["library"]);
    let attached = find("library.attachedTechnology");
    assert_eq!(
        annotations(attached),
        (
            Some(bool(true)),
            Some(bool(false)),
            Some(bool(true)),
            Some(bool(false))
        )
    );
    assert_eq!(required(attached), ["library"]);

    // The optional cell argument is advertised on all three
    // library-technology tools (never required), and the attach
    // description names the cell rung in the precedence.
    for name in [
        "library.attachTechnology",
        "library.detachTechnology",
        "library.attachedTechnology",
    ] {
        let tool = find(name);
        let properties = tool
            .get("inputSchema")
            .and_then(|schema| schema.get("properties"))
            .expect("inputSchema properties");
        let cell = properties
            .get("cell")
            .unwrap_or_else(|| panic!("{name} advertises a cell property"));
        assert_eq!(
            cell.get("type").and_then(|value| value.as_str()),
            Some("string"),
            "{name} cell property"
        );
        assert!(
            !required(tool).iter().any(|field| field == "cell"),
            "{name} must not require cell"
        );
    }
    let attach_description = find("library.attachTechnology")
        .get("description")
        .and_then(|value| value.as_str())
        .expect("attach description");
    assert!(
        attach_description.contains("sidecar > cell > library > workspace"),
        "attach description names the cell rung precedence: {attach_description}"
    );
}

#[test]
fn library_cell_attach_detach_attached_round_trip_leaves_library_rung() {
    let root = manager_project();
    TechnologyStore::save_new(&root, "other", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let registry_path = LibraryTechnologies::file_path(&root);

    // Attach the cell rung (analog/inv -> other); the library rung
    // (analog -> demo from the fixture) is untouched.
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "library.attachTechnology",
            "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"other\"}",
        )],
    );
    let attached = structured(&responses[0]).clone();
    assert_eq!(
        attached.get("library").and_then(|value| value.as_str()),
        Some("analog")
    );
    assert_eq!(
        attached.get("cell").and_then(|value| value.as_str()),
        Some("inv")
    );
    assert_eq!(
        attached.get("technology").and_then(|value| value.as_str()),
        Some("other")
    );
    // The persisted registry is schema version 2 with a cell entry.
    let text = std::fs::read_to_string(&registry_path).unwrap();
    assert!(text.contains("\"schemaVersion\": 2"), "{text}");
    assert!(text.contains("\"cell\": \"inv\""), "{text}");
    let registry = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(registry.get("analog"), Some("demo"));
    assert_eq!(registry.get_cell("analog", "inv"), Some("other"));

    // attachedTechnology with cell echoes the cell rung; without
    // cell it still reports the library rung exactly as before.
    let responses = serve(
        &server,
        &[
            tool_call(
                2,
                "library.attachedTechnology",
                "{\"library\":\"analog\",\"cell\":\"inv\"}",
            ),
            tool_call(3, "library.attachedTechnology", "{\"library\":\"analog\"}"),
        ],
    );
    let cell_entry = structured(&responses[0]).clone();
    assert_eq!(
        cell_entry.get("cell").and_then(|value| value.as_str()),
        Some("inv")
    );
    assert_eq!(
        cell_entry
            .get("technology")
            .and_then(|value| value.as_str()),
        Some("other")
    );
    assert_eq!(cell_entry.get("exists"), Some(&JsonValue::Bool(true)));
    let library_entry = structured(&responses[1]).clone();
    assert_eq!(
        library_entry
            .get("technology")
            .and_then(|value| value.as_str()),
        Some("demo")
    );
    assert!(library_entry.get("cell").is_none(), "{library_entry:?}");

    // Detaching the cell clears only the cell rung; a second cell
    // detach is idempotent and writes nothing.
    let responses = serve(
        &server,
        &[tool_call(
            4,
            "library.detachTechnology",
            "{\"library\":\"analog\",\"cell\":\"inv\"}",
        )],
    );
    let detached = structured(&responses[0]).clone();
    assert_eq!(
        detached.get("cell").and_then(|value| value.as_str()),
        Some("inv")
    );
    assert_eq!(detached.get("technology"), Some(&JsonValue::Null));
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog"),
        Some("demo"),
        "library entry survives a cell detach"
    );
    let after_detach = std::fs::read(&registry_path).unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                5,
                "library.detachTechnology",
                "{\"library\":\"analog\",\"cell\":\"inv\"}",
            ),
            tool_call(
                6,
                "library.attachedTechnology",
                "{\"library\":\"analog\",\"cell\":\"inv\"}",
            ),
            tool_call(7, "library.attachedTechnology", "{\"library\":\"analog\"}"),
        ],
    );
    assert_eq!(structured(&responses[0]), &detached);
    assert_eq!(
        structured(&responses[1]).get("technology"),
        Some(&JsonValue::Null)
    );
    assert_eq!(
        structured(&responses[1]).get("exists"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(
        structured(&responses[2])
            .get("technology")
            .and_then(|value| value.as_str()),
        Some("demo")
    );
    assert_eq!(std::fs::read(&registry_path).unwrap(), after_detach);

    // Detaching the library rung (no cell) leaves a cell entry alone.
    let responses = serve(
        &server,
        &[tool_call(
            8,
            "library.attachTechnology",
            "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"other\"}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let responses = serve(
        &server,
        &[tool_call(
            9,
            "library.detachTechnology",
            "{\"library\":\"analog\"}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let registry = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(registry.get("analog"), None);
    assert_eq!(registry.get_cell("analog", "inv"), Some("other"));
}

#[test]
fn library_cell_unknown_library_cell_or_technology_leaves_registry_untouched() {
    let root = manager_project();
    TechnologyStore::save_new(&root, "other", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let registry_path = LibraryTechnologies::file_path(&root);
    let before = std::fs::read(&registry_path).unwrap();

    let responses = serve(
        &server,
        &[
            // Unknown cell (validated before the technology).
            tool_call(
                1,
                "library.attachTechnology",
                "{\"library\":\"analog\",\"cell\":\"nope\",\"name\":\"demo\"}",
            ),
            tool_call(
                2,
                "library.attachTechnology",
                "{\"library\":\"analog\",\"cell\":\"nope\",\"name\":\"missing\"}",
            ),
            // Unknown library wins over an unknown cell.
            tool_call(
                3,
                "library.attachTechnology",
                "{\"library\":\"nope\",\"cell\":\"inv\",\"name\":\"demo\"}",
            ),
            // Unknown technology for a known cell.
            tool_call(
                4,
                "library.attachTechnology",
                "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"missing\"}",
            ),
            tool_call(
                5,
                "library.detachTechnology",
                "{\"library\":\"analog\",\"cell\":\"nope\"}",
            ),
            tool_call(
                6,
                "library.attachedTechnology",
                "{\"library\":\"analog\",\"cell\":\"nope\"}",
            ),
            tool_call(
                7,
                "library.detachTechnology",
                "{\"library\":\"nope\",\"cell\":\"inv\"}",
            ),
            tool_call(
                8,
                "library.attachedTechnology",
                "{\"library\":\"nope\",\"cell\":\"inv\"}",
            ),
        ],
    );
    for response in &responses {
        assert_eq!(error_code(response), -32001, "{response:?}");
    }
    assert_eq!(
        error_message(&responses[0]),
        "cell 'analog/nope' does not exist"
    );
    assert_eq!(
        error_message(&responses[1]),
        "cell 'analog/nope' does not exist"
    );
    assert_eq!(
        error_message(&responses[2]),
        "library 'nope' does not exist"
    );
    assert_eq!(error_message(&responses[3]), "unknown technology 'missing'");
    assert_eq!(
        error_message(&responses[4]),
        "cell 'analog/nope' does not exist"
    );
    assert_eq!(
        error_message(&responses[5]),
        "cell 'analog/nope' does not exist"
    );
    assert_eq!(
        error_message(&responses[6]),
        "library 'nope' does not exist"
    );
    assert_eq!(
        error_message(&responses[7]),
        "library 'nope' does not exist"
    );
    assert_eq!(std::fs::read(&registry_path).unwrap(), before);
}

#[test]
fn library_cell_bad_arg_types_are_32602_before_no_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            tool_call(
                1,
                "library.attachTechnology",
                "{\"library\":\"analog\",\"cell\":42,\"name\":\"demo\"}",
            ),
            tool_call(
                2,
                "library.detachTechnology",
                "{\"library\":\"analog\",\"cell\":true}",
            ),
            tool_call(
                3,
                "library.attachedTechnology",
                "{\"library\":\"analog\",\"cell\":null}",
            ),
            tool_call(
                4,
                "library.attachedTechnology",
                "{\"library\":\"analog\",\"cell\":[\"inv\"]}",
            ),
            // A well-typed cell without an active project is -32003.
            tool_call(
                5,
                "library.attachTechnology",
                "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"demo\"}",
            ),
            tool_call(
                6,
                "library.detachTechnology",
                "{\"library\":\"analog\",\"cell\":\"inv\"}",
            ),
            tool_call(
                7,
                "library.attachedTechnology",
                "{\"library\":\"analog\",\"cell\":\"inv\"}",
            ),
        ],
    );
    for response in &responses[..4] {
        assert_eq!(error_code(response), -32602, "{response:?}");
        assert!(
            error_message(response).contains("'cell'"),
            "bad cell type names the field: {response:?}"
        );
    }
    for response in &responses[4..] {
        assert_eq!(error_code(response), -32003, "{response:?}");
    }
}

#[test]
fn library_v1_registry_fixture_resolves_the_library_rung() {
    let root = manager_project();
    TechnologyStore::save_new(&root, "other", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    let registry_path = LibraryTechnologies::file_path(&root);
    // A schema-version-1 fixture as written before the cell rung:
    // no cell keys, library rung only.
    std::fs::write(
        &registry_path,
        "{\n  \"schemaVersion\": 1,\n  \"libraries\": [\n    {\n      \"library\": \"analog\",\n      \"technology\": \"demo\"\n    }\n  ]\n}\n",
    )
    .unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[
            tool_call(1, "library.attachedTechnology", "{\"library\":\"analog\"}"),
            tool_call(
                2,
                "library.attachedTechnology",
                "{\"library\":\"analog\",\"cell\":\"inv\"}",
            ),
        ],
    );
    let library_entry = structured(&responses[0]).clone();
    assert_eq!(
        library_entry
            .get("technology")
            .and_then(|value| value.as_str()),
        Some("demo"),
        "v1 fixture resolves the library rung: {library_entry:?}"
    );
    assert_eq!(library_entry.get("exists"), Some(&JsonValue::Bool(true)));
    let cell_entry = structured(&responses[1]).clone();
    assert_eq!(cell_entry.get("technology"), Some(&JsonValue::Null));
    assert_eq!(cell_entry.get("exists"), Some(&JsonValue::Bool(false)));

    // Attaching a cell upgrades the file to version 2 and preserves
    // the library rung loaded from version 1.
    let responses = serve(
        &server,
        &[tool_call(
            3,
            "library.attachTechnology",
            "{\"library\":\"analog\",\"cell\":\"inv\",\"name\":\"other\"}",
        )],
    );
    assert!(responses[0].get("result").is_some(), "{responses:?}");
    let registry = LibraryTechnologies::load(&root).unwrap();
    assert_eq!(registry.get("analog"), Some("demo"));
    assert_eq!(registry.get_cell("analog", "inv"), Some("other"));
    let text = std::fs::read_to_string(&registry_path).unwrap();
    assert!(text.contains("\"schemaVersion\": 2"), "{text}");
}

/// Drives one tool call on a worker thread while the test thread
/// holds the public project commit lock
/// ([`project_commit_lock`]).
///
/// Synchronization is channel-based, not sleep-based: the worker
/// signals on `started` immediately before serving, and the test
/// thread asserts the call is still pending (its `done` channel
/// yields nothing within a short bounded window, which is a
/// failure guard rather than a sync sleep), runs `while_blocked`,
/// then drops the guard. The single response must then arrive
/// within a generous bounded timeout (failure guard only) and the
/// worker is joined.
///
/// No lock-timeout test lives here: the public helper's 30-second
/// poll budget is deliberately untestable at that length, and the
/// shortened-timeout seam behind it is private to `icstudio-command`
/// (its unit tests cover the `WouldBlock` timeout wording).
fn serve_blocked_by_commit_lock(
    root: &std::path::Path,
    request: String,
    while_blocked: impl FnOnce(),
) -> JsonValue {
    let guard = project_commit_lock(root).expect("test thread acquires the commit lock");
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<Vec<JsonValue>>();
    std::thread::scope(|scope| {
        let worker_root = root.to_path_buf();
        let worker = scope.spawn(move || {
            let server = McpServer::new(worker_root.clone(), Some(worker_root));
            let _ = started_tx.send(());
            let responses = serve(&server, &[request]);
            let _ = done_tx.send(responses);
        });
        started_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("worker thread started");
        match done_rx.recv_timeout(Duration::from_millis(500)) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                panic!("worker exited without responding while the commit lock was held")
            }
            Ok(responses) => {
                panic!("tool call completed while the commit lock was held: {responses:?}")
            }
        }
        while_blocked();
        drop(guard);
        let responses = done_rx
            .recv_timeout(Duration::from_secs(30))
            .expect("tool call completes after the commit lock is released");
        worker.join().expect("worker thread join");
        responses
            .into_iter()
            .next()
            .expect("one response for one request")
    })
}

#[test]
fn library_attach_blocks_on_commit_lock_then_completes() {
    let root = manager_project();
    TechnologyStore::save_new(&root, "other", &parse_lef(LEF_FIXTURE).unwrap()).unwrap();
    let registry_path = LibraryTechnologies::file_path(&root);
    let registry_before = std::fs::read(&registry_path).unwrap();

    let response = serve_blocked_by_commit_lock(
        &root,
        tool_call(
            1,
            "library.attachTechnology",
            "{\"library\":\"analog\",\"name\":\"other\"}",
        ),
        || {
            assert_eq!(
                std::fs::read(&registry_path).unwrap(),
                registry_before,
                "registry untouched while the commit lock is held"
            );
        },
    );

    let attached = structured(&response).clone();
    assert_eq!(
        attached.get("library").and_then(|value| value.as_str()),
        Some("analog")
    );
    assert_eq!(
        attached.get("technology").and_then(|value| value.as_str()),
        Some("other")
    );
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog"),
        Some("other"),
        "attach persisted once the lock was released"
    );
    // flock protocol: the lock file persists after release (only the
    // kernel lock is dropped); a fresh acquire succeeds immediately.
    assert!(
        root.join(".icstudio").join("commit.lock").exists(),
        "commit.lock persists after release under the flock protocol"
    );
    let _guard = icstudio_command::project_commit_lock(&root)
        .expect("lock reacquires immediately after release");
}

#[test]
fn library_detach_blocks_on_commit_lock_then_completes() {
    let root = manager_project();
    let registry_path = LibraryTechnologies::file_path(&root);
    let registry_before = std::fs::read(&registry_path).unwrap();

    let response = serve_blocked_by_commit_lock(
        &root,
        tool_call(1, "library.detachTechnology", "{\"library\":\"analog\"}"),
        || {
            assert_eq!(
                std::fs::read(&registry_path).unwrap(),
                registry_before,
                "registry untouched while the commit lock is held"
            );
        },
    );

    let detached = structured(&response).clone();
    assert_eq!(
        detached.get("library").and_then(|value| value.as_str()),
        Some("analog")
    );
    assert_eq!(detached.get("technology"), Some(&JsonValue::Null));
    assert_eq!(
        LibraryTechnologies::load(&root).unwrap().get("analog"),
        None,
        "detach persisted once the lock was released"
    );
    assert!(
        root.join(".icstudio").join("commit.lock").exists(),
        "commit.lock persists after release under the flock protocol"
    );
    let _guard = icstudio_command::project_commit_lock(&root)
        .expect("lock reacquires immediately after release");
}
