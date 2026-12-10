//! Layout MCP surface: `layout.create`, `layout.inspect`, dry-run and
//! committed patches through the revision-checked store, stale revisions,
//! bad operations, and the documented error codes.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{
    Geometry, Instance, Layout, LayoutCell, LayoutShape, LayoutStore, ProjectStore, Rect, Transform,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-layout-{}-{}",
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

fn rect_shape(layer: u16, datatype: u16, rect: Rect) -> LayoutShape {
    LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Rectangle(rect),
    }
}

/// TOP holds two rectangles and one LEAF instance; LEAF holds one rectangle.
fn chip_layout() -> Layout {
    let leaf = LayoutCell {
        name: "LEAF".to_string(),
        shapes: vec![rect_shape(
            10,
            2,
            Rect::new(0, 0, 20, 10).expect("leaf rectangle"),
        )],
        instances: Vec::new(),
    };
    let top = LayoutCell {
        name: "TOP".to_string(),
        shapes: vec![
            rect_shape(1, 0, Rect::new(0, 0, 100, 50).expect("top rectangle")),
            rect_shape(2, 5, Rect::new(200, 0, 260, 40).expect("second rectangle")),
        ],
        instances: vec![Instance {
            name: "leaf".to_string(),
            cell: "LEAF".to_string(),
            origin: (300, 0),
            transform: Transform::R0,
        }],
    };
    Layout {
        name: "chip".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: [("LEAF".to_string(), leaf), ("TOP".to_string(), top)]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
    }
}

/// A project root with `chip` stored at revision 1.
fn chip_project() -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "layout-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    assert_eq!(LayoutStore::save_at(&root, 0, &chip_layout()).unwrap(), 1);
    root
}

fn cell_counts(summary: &JsonValue, name: &str) -> (i64, i64) {
    let cell = summary
        .get("cells")
        .expect("cells")
        .as_array()
        .expect("cells array")
        .iter()
        .find(|cell| cell.get("name").and_then(JsonValue::as_str) == Some(name))
        .unwrap_or_else(|| panic!("cell '{name}' in summary"));
    (
        cell.get("shapes").and_then(JsonValue::as_i64).unwrap(),
        cell.get("instances").and_then(JsonValue::as_i64).unwrap(),
    )
}

#[test]
fn layout_inspect_summarizes_identity_cells_and_layers() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(1, "layout.inspect", "{\"name\":\"chip\"}")],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("name").unwrap().as_str(), Some("chip"));
    assert_eq!(summary.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(summary.get("top").unwrap().as_str(), Some("TOP"));
    assert_eq!(cell_counts(summary, "LEAF"), (1, 0));
    assert_eq!(cell_counts(summary, "TOP"), (2, 1));
    let layers: Vec<(i64, i64)> = summary
        .get("layers")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|layer| {
            (
                layer.get("layer").unwrap().as_i64().unwrap(),
                layer.get("datatype").unwrap().as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(layers, [(1, 0), (2, 5), (10, 2)]);
}

#[test]
fn layout_inspect_is_bounded() {
    let root = unique_temp();
    let mut layout = chip_layout();
    for index in 0..70 {
        let name = format!("EMPTY{index:02}");
        layout.cells.insert(
            name.clone(),
            LayoutCell {
                name,
                shapes: Vec::new(),
                instances: Vec::new(),
            },
        );
    }
    LayoutStore::save_at(&root, 0, &layout).unwrap();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(2, "layout.inspect", "{\"name\":\"chip\"}")],
    );
    let cells = structured(&responses[0])
        .get("cells")
        .unwrap()
        .as_array()
        .unwrap();
    assert_eq!(cells.len(), 64);
}

#[test]
fn layout_patch_dry_run_previews_without_writing() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let before = std::fs::read(LayoutStore::path(&root, "chip").unwrap()).unwrap();
    let arguments = "{\"name\":\"chip\",\"expectedRevision\":1,\"dryRun\":true,\
\"operations\":[{\"op\":\"add_rectangle\",\"cell\":\"TOP\",\"layer\":4,\"datatype\":1,\
\"x\":10,\"y\":20,\"w\":30,\"h\":40}]}";
    let responses = serve(&server, &[tool_call(3, "layout.patch", arguments)]);
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("dryRun").unwrap(), &JsonValue::Bool(true));
    assert_eq!(summary.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(summary.get("nextRevision").unwrap().as_i64(), Some(2));
    assert_eq!(
        summary.get("describe").unwrap().as_str(),
        Some("1 operations: add_rectangle x1")
    );
    assert_eq!(summary.get("top").unwrap().as_str(), Some("TOP"));
    assert_eq!(cell_counts(summary, "TOP"), (3, 1));

    // Nothing was written: same revision, same stream bytes, same shape count.
    let (stored, revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(stored.cells["TOP"].shapes.len(), 2);
    assert_eq!(
        std::fs::read(LayoutStore::path(&root, "chip").unwrap()).unwrap(),
        before
    );
}

#[test]
fn layout_patch_commit_advances_the_revision_from_disk() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = "{\"name\":\"chip\",\"expectedRevision\":1,\
\"operations\":[{\"op\":\"add_rectangle\",\"cell\":\"TOP\",\"layer\":4,\"datatype\":1,\
\"x\":10,\"y\":20,\"w\":30,\"h\":40},\
{\"op\":\"move_shape\",\"cell\":\"TOP\",\"index\":0,\"dx\":5,\"dy\":6},\
{\"op\":\"remove_shape\",\"cell\":\"LEAF\",\"index\":0}]}";
    let responses = serve(&server, &[tool_call(4, "layout.patch", arguments)]);
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("dryRun").unwrap(), &JsonValue::Bool(false));
    assert_eq!(summary.get("revision").unwrap().as_i64(), Some(2));
    assert_eq!(
        summary.get("describe").unwrap().as_str(),
        Some("3 operations: add_rectangle x1, move_shape x1, remove_shape x1")
    );

    // The revision advanced on disk and every operation is durable.
    let (stored, revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(revision, 2);
    assert_eq!(stored.cells["TOP"].shapes.len(), 3);
    assert_eq!(
        stored.cells["TOP"].shapes[0].geometry,
        Geometry::Rectangle(Rect::new(5, 6, 105, 56).unwrap())
    );
    assert!(stored.cells["LEAF"].shapes.is_empty());

    // A second commit starts from the revision read back from disk.
    let arguments = "{\"name\":\"chip\",\"expectedRevision\":2,\
\"operations\":[{\"op\":\"remove_shape\",\"cell\":\"TOP\",\"index\":2}]}";
    let responses = serve(&server, &[tool_call(5, "layout.patch", arguments)]);
    assert_eq!(
        structured(&responses[0]).get("revision").unwrap().as_i64(),
        Some(3)
    );
    let (stored, revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(revision, 3);
    assert_eq!(stored.cells["TOP"].shapes.len(), 2);
}

#[test]
fn stale_layout_patch_is_rejected_and_leaves_the_file_unchanged() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Another writer advances the stored layout to revision 2.
    let (mut external, revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(revision, 1);
    external
        .cells
        .get_mut("TOP")
        .unwrap()
        .shapes
        .push(rect_shape(7, 0, Rect::new(500, 500, 520, 520).unwrap()));
    assert_eq!(LayoutStore::save_at(&root, 1, &external).unwrap(), 2);
    let before = std::fs::read(LayoutStore::path(&root, "chip").unwrap()).unwrap();

    let arguments = "{\"name\":\"chip\",\"expectedRevision\":1,\
\"operations\":[{\"op\":\"add_rectangle\",\"cell\":\"TOP\",\"layer\":8,\"datatype\":0,\
\"x\":0,\"y\":0,\"w\":1,\"h\":1}]}";
    let responses = serve(&server, &[tool_call(6, "layout.patch", arguments)]);
    assert_eq!(error_code(&responses[0]), -32004);
    assert!(
        error_message(&responses[0]).contains("revision conflict: expected 1, current 2"),
        "{}",
        error_message(&responses[0])
    );

    // The stale patch changed nothing.
    assert_eq!(LayoutStore::revision(&root, "chip").unwrap(), 2);
    assert_eq!(
        std::fs::read(LayoutStore::path(&root, "chip").unwrap()).unwrap(),
        before
    );
}

#[test]
fn bad_layout_operations_are_invalid_params_and_never_write() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Unknown operation.
            tool_call(
                7,
                "layout.patch",
                "{\"name\":\"chip\",\"expectedRevision\":1,\"operations\":[{\"op\":\"rename_cell\"}]}",
            ),
            // Shape index out of range.
            tool_call(
                8,
                "layout.patch",
                "{\"name\":\"chip\",\"expectedRevision\":1,\
\"operations\":[{\"op\":\"remove_shape\",\"cell\":\"TOP\",\"index\":99}]}",
            ),
            // Inverted rectangle.
            tool_call(
                9,
                "layout.patch",
                "{\"name\":\"chip\",\"expectedRevision\":1,\
\"operations\":[{\"op\":\"add_rectangle\",\"cell\":\"TOP\",\"layer\":1,\"datatype\":0,\
\"x\":0,\"y\":0,\"w\":-5,\"h\":10}]}",
            ),
            // Unknown cell.
            tool_call(
                10,
                "layout.patch",
                "{\"name\":\"chip\",\"expectedRevision\":1,\
\"operations\":[{\"op\":\"move_shape\",\"cell\":\"GHOST\",\"index\":0,\"dx\":1,\"dy\":1}]}",
            ),
            // Operations must be an array.
            tool_call(
                11,
                "layout.patch",
                "{\"name\":\"chip\",\"expectedRevision\":1,\"operations\":{}}",
            ),
            // A later failing operation discards the earlier ones.
            tool_call(
                12,
                "layout.patch",
                "{\"name\":\"chip\",\"expectedRevision\":1,\
\"operations\":[{\"op\":\"add_rectangle\",\"cell\":\"TOP\",\"layer\":1,\"datatype\":0,\
\"x\":0,\"y\":0,\"w\":1,\"h\":1},\
{\"op\":\"remove_shape\",\"cell\":\"TOP\",\"index\":99}]}",
            ),
        ],
    );
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    // None of the rejected patches reached the store.
    let (stored, revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(stored.cells["TOP"].shapes.len(), 2);
}

#[test]
fn unknown_layout_is_a_missing_resource() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            tool_call(13, "layout.inspect", "{\"name\":\"missing\"}"),
            tool_call(
                14,
                "layout.patch",
                "{\"name\":\"missing\",\"expectedRevision\":0,\"operations\":[]}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert_eq!(error_code(&responses[1]), -32001);
}

#[test]
fn layout_tools_require_an_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            tool_call(15, "layout.inspect", "{\"name\":\"chip\"}"),
            tool_call(
                16,
                "layout.patch",
                "{\"name\":\"chip\",\"expectedRevision\":0,\"operations\":[]}",
            ),
            tool_call(17, "layout.create", "{\"name\":\"fresh\"}"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32003);
    assert_eq!(error_code(&responses[2]), -32003);
}

#[test]
fn layout_create_persists_an_empty_layout_at_revision_1_and_inspect_agrees() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(20, "layout.create", "{\"name\":\"fresh\"}"),
            tool_call(21, "layout.inspect", "{\"name\":\"fresh\"}"),
        ],
    );
    let created = structured(&responses[0]);
    assert_eq!(created.get("name").unwrap().as_str(), Some("fresh"));
    assert_eq!(created.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(created.get("top").unwrap().as_str(), Some("fresh"));
    assert_eq!(cell_counts(created, "fresh"), (0, 0));
    assert_eq!(created.get("layers").unwrap().as_array().unwrap().len(), 0);
    // The create summary is exactly the inspect summary of the stored layout.
    assert_eq!(structured(&responses[0]), structured(&responses[1]));

    let (stored, revision) = LayoutStore::open(&root, "fresh").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(stored.name, "fresh");
    assert_eq!(stored.top, "fresh");
    assert!(
        (stored.dbu_in_meters - 1e-9).abs() <= 1e-9 * 1e-12,
        "default dbu {} should be 1e-9",
        stored.dbu_in_meters
    );
    assert_eq!(stored.cells.len(), 1);
    assert!(stored.cells["fresh"].shapes.is_empty());
    assert!(stored.cells["fresh"].instances.is_empty());
    stored.validate().expect("created layout is valid");
}

#[test]
fn layout_create_with_custom_top_and_dbu_is_honoured() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                22,
                "layout.create",
                "{\"name\":\"custom\",\"top\":\"MYTOP\",\"dbu\":1e-6}",
            ),
            tool_call(23, "layout.inspect", "{\"name\":\"custom\"}"),
        ],
    );
    let created = structured(&responses[0]);
    assert_eq!(created.get("name").unwrap().as_str(), Some("custom"));
    assert_eq!(created.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(created.get("top").unwrap().as_str(), Some("MYTOP"));
    assert_eq!(cell_counts(created, "MYTOP"), (0, 0));
    // Inspect agrees on the custom top cell.
    assert_eq!(structured(&responses[0]), structured(&responses[1]));

    let (stored, revision) = LayoutStore::open(&root, "custom").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(stored.top, "MYTOP");
    assert!(
        (stored.dbu_in_meters - 1e-6).abs() <= 1e-6 * 1e-12,
        "custom dbu {} should be 1e-6",
        stored.dbu_in_meters
    );
    assert_eq!(stored.cells.len(), 1);
    assert!(stored.cells.contains_key("MYTOP"));
}

#[test]
fn duplicate_layout_create_is_a_named_error_and_leaves_the_stored_layout_unchanged() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let before = std::fs::read(LayoutStore::path(&root, "chip").unwrap()).unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            24,
            "layout.create",
            "{\"name\":\"chip\",\"top\":\"OTHER\",\"dbu\":1e-6}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("layout 'chip' already exists"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(
        std::fs::read(LayoutStore::path(&root, "chip").unwrap()).unwrap(),
        before
    );
    let (stored, revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(stored, chip_layout());
}

#[test]
fn bad_layout_create_parameters_are_invalid_params_and_never_write() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            // Missing name.
            tool_call(25, "layout.create", "{}"),
            // Name must be a string.
            tool_call(26, "layout.create", "{\"name\":42}"),
            // Top must be a string.
            tool_call(27, "layout.create", "{\"name\":\"fresh\",\"top\":42}"),
            // Dbu must be a number.
            tool_call(28, "layout.create", "{\"name\":\"fresh\",\"dbu\":\"1e-9\"}"),
            // Dbu must be positive.
            tool_call(29, "layout.create", "{\"name\":\"fresh\",\"dbu\":0}"),
            tool_call(30, "layout.create", "{\"name\":\"fresh\",\"dbu\":-1e-9}"),
            // Dbu must be finite.
            tool_call(31, "layout.create", "{\"name\":\"fresh\",\"dbu\":1e999}"),
        ],
    );
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    // None of the rejected creates reached the store.
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
}

#[test]
fn invalid_layout_create_is_a_named_execution_error_and_never_writes() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(32, "layout.create", "{\"name\":\"\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("invalid layout ''"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
}
