//! Layout MCP surface: `layout.create`, `layout.inspect`, dry-run and
//! committed patches through the revision-checked store, stale revisions,
//! bad operations, OASIS/GDSII/DEF `layout.import` and OASIS/GDSII/DEF
//! `layout.export`, and the documented error codes.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{
    DefComponent, DefDesign, Geometry, Instance, Layout, LayoutCell, LayoutShape, LayoutStore,
    ProjectStore, Rect, Transform, parse_def, read_gds, read_oasis,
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

/// Per-cell shape geometry of a layout, for round-trip equality checks.
fn cell_shapes(layout: &Layout) -> Vec<(String, Vec<LayoutShape>)> {
    layout
        .cells
        .values()
        .map(|cell| (cell.name.clone(), cell.shapes.clone()))
        .collect()
}

#[test]
fn layout_export_oasis_and_gds_write_parseable_files_and_report_the_documented_shape() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let (stored, stored_revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(stored_revision, 1);

    for (format, relativepath) in [
        ("oasis", "exports/nested/chip.oasis"),
        ("gds", "exports/nested/chip.gds"),
    ] {
        // Pre-seed the destination with longer junk: parent directories do
        // not exist yet and an existing file is truncated/replaced, not
        // refused (the CLI `layout export` overwrite policy).
        let destination = root.join(relativepath);
        std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
        std::fs::write(&destination, vec![b'x'; 10_000]).unwrap();
        let arguments =
            format!("{{\"name\":\"chip\",\"format\":\"{format}\",\"path\":\"{relativepath}\"}}");
        let responses = serve(&server, &[tool_call(40, "layout.export", &arguments)]);
        let summary = structured(&responses[0]).clone();
        // Documented shape: {name, format, path, bytes, top, revision} and
        // nothing else (in particular, no `cells` member).
        assert_eq!(summary.get("name").unwrap().as_str(), Some("chip"));
        assert_eq!(summary.get("format").unwrap().as_str(), Some(format));
        assert_eq!(summary.get("path").unwrap().as_str(), Some(relativepath));
        assert_eq!(summary.get("top").unwrap().as_str(), Some("TOP"));
        assert_eq!(summary.get("revision").unwrap().as_i64(), Some(1));
        assert!(summary.get("cells").is_none(), "{summary:?}");

        let bytes = std::fs::read(&destination).unwrap();
        assert!(!bytes.is_empty(), "{format}");
        assert_eq!(
            summary.get("bytes").unwrap().as_i64(),
            Some(bytes.len() as i64),
            "{format}: junk must have been truncated away"
        );

        // The bytes parse back with the matching reader carrying the same
        // top cell and shape geometry as the stored layout.
        let parsed = if format == "oasis" {
            read_oasis(&bytes).expect("parse exported OASIS")
        } else {
            read_gds(&bytes).expect("parse exported GDS")
        };
        assert_eq!(parsed.top, stored.top, "{format}");
        assert_eq!(cell_shapes(&parsed), cell_shapes(&stored), "{format}");
    }

    // Exporting did not modify the stored layout.
    let (again, revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(again, stored);
}

#[test]
fn layout_import_of_exported_bytes_stores_at_revision_1_and_inspect_agrees() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let (stored, _) = LayoutStore::open(&root, "chip").unwrap();

    for (format, extension) in [("oasis", "oasis"), ("gds", "gds")] {
        let relativepath = format!("chip.{extension}");
        let imported_name = format!("chip-{extension}-import");
        let export_arguments =
            format!("{{\"name\":\"chip\",\"format\":\"{format}\",\"path\":\"{relativepath}\"}}");
        let import_arguments = format!(
            "{{\"name\":\"{imported_name}\",\"format\":\"{format}\",\"path\":\"{relativepath}\"}}"
        );
        let inspect_arguments = format!("{{\"name\":\"{imported_name}\"}}");
        let responses = serve(
            &server,
            &[
                tool_call(41, "layout.export", &export_arguments),
                tool_call(42, "layout.import", &import_arguments),
                tool_call(43, "layout.inspect", &inspect_arguments),
            ],
        );
        let imported = structured(&responses[1]).clone();
        assert_eq!(
            imported.get("name").unwrap().as_str(),
            Some(imported_name.as_str())
        );
        assert_eq!(imported.get("revision").unwrap().as_i64(), Some(1));
        assert_eq!(imported.get("top").unwrap().as_str(), Some("TOP"));
        assert_eq!(cell_counts(&imported, "LEAF").0, 1);
        assert_eq!(cell_counts(&imported, "TOP").0, 2);
        // The import summary is exactly the inspect summary of the stored
        // layout.
        assert_eq!(structured(&responses[1]), structured(&responses[2]));

        // The stored geometry equals the original layout's geometry at
        // revision 1, under the new name with the top cell unchanged.
        let (reopened, revision) = LayoutStore::open(&root, &imported_name).unwrap();
        assert_eq!(revision, 1);
        assert_eq!(reopened.name, imported_name);
        assert_eq!(reopened.top, stored.top);
        assert_eq!(cell_shapes(&reopened), cell_shapes(&stored), "{format}");
        assert!(
            (reopened.dbu_in_meters - stored.dbu_in_meters).abs() <= stored.dbu_in_meters * 1e-9,
            "{format}: dbu {} vs {}",
            reopened.dbu_in_meters,
            stored.dbu_in_meters
        );
        reopened.validate().expect("imported layout is valid");
    }
}

#[test]
fn duplicate_layout_import_is_refused_by_name_and_leaves_the_stored_layout_unchanged() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                44,
                "layout.export",
                "{\"name\":\"chip\",\"format\":\"oasis\",\"path\":\"chip.oasis\"}",
            ),
            tool_call(
                45,
                "layout.import",
                "{\"name\":\"imported\",\"format\":\"oasis\",\"path\":\"chip.oasis\"}",
            ),
        ],
    );
    assert_eq!(
        structured(&responses[1]).get("revision").unwrap().as_i64(),
        Some(1)
    );
    let stored_file = LayoutStore::path(&root, "imported").unwrap();
    let before = std::fs::read(&stored_file).unwrap();

    let responses = serve(
        &server,
        &[tool_call(
            46,
            "layout.import",
            "{\"name\":\"imported\",\"format\":\"oasis\",\"path\":\"chip.oasis\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("layout 'imported' already exists"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(std::fs::read(&stored_file).unwrap(), before);
    let (_, revision) = LayoutStore::open(&root, "imported").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(
        LayoutStore::list(&root).unwrap(),
        vec!["chip".to_string(), "imported".to_string()]
    );
}

#[test]
fn layout_export_and_import_reject_absolute_and_parent_paths() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let escape = root.parent().unwrap().join("escape-chip.oasis");
    let _ = std::fs::remove_file(&escape);
    let mut requests = Vec::new();
    let mut id = 50;
    for path in [
        "/tmp/chip.oasis",
        "../escape-chip.oasis",
        "exports/../chip.oasis",
        "",
    ] {
        for tool in ["layout.export", "layout.import"] {
            let arguments =
                format!("{{\"name\":\"chip\",\"format\":\"oasis\",\"path\":\"{path}\"}}");
            requests.push(tool_call(id, tool, &arguments));
            id += 1;
        }
    }
    let responses = serve(&server, &requests);
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(
            error_code(response),
            -32602,
            "response {index}: {response:?}"
        );
    }
    assert!(!escape.exists(), "no file may escape the active project");
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
}

#[test]
fn layout_export_and_import_reject_unknown_formats_and_bad_arguments() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                60,
                "layout.export",
                "{\"name\":\"chip\",\"format\":\"lef\",\"path\":\"chip.lef\"}",
            ),
            tool_call(
                61,
                "layout.import",
                "{\"name\":\"imported\",\"format\":\"dxf\",\"path\":\"chip.dxf\"}",
            ),
            // Missing fields.
            tool_call(62, "layout.export", "{}"),
            tool_call(63, "layout.import", "{}"),
            tool_call(64, "layout.export", "{\"name\":\"chip\"}"),
            tool_call(
                65,
                "layout.import",
                "{\"name\":\"imported\",\"format\":\"oasis\"}",
            ),
            // Wrong-typed fields.
            tool_call(
                66,
                "layout.export",
                "{\"name\":42,\"format\":\"oasis\",\"path\":\"chip.oasis\"}",
            ),
            tool_call(
                67,
                "layout.import",
                "{\"name\":\"imported\",\"format\":42,\"path\":\"chip.oasis\"}",
            ),
            tool_call(
                68,
                "layout.export",
                "{\"name\":\"chip\",\"format\":\"oasis\",\"path\":42}",
            ),
        ],
    );
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
    }
    assert!(
        error_message(&responses[0])
            .contains("unknown layout format 'lef'; expected 'oasis|gds|def'"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[1])
            .contains("unknown layout format 'dxf'; expected 'oasis|gds|def'"),
        "{}",
        error_message(&responses[1])
    );
    // None of the rejected calls wrote anything.
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
}

#[test]
fn unknown_layout_export_and_missing_import_file_are_named_execution_errors() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                70,
                "layout.export",
                "{\"name\":\"missing\",\"format\":\"oasis\",\"path\":\"missing.oasis\"}",
            ),
            tool_call(
                71,
                "layout.import",
                "{\"name\":\"imported\",\"format\":\"gds\",\"path\":\"nope.gds\"}",
            ),
            tool_call(
                72,
                "layout.import",
                "{\"name\":\"imported\",\"format\":\"oasis\",\"path\":\"nope.oasis\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("unknown layout 'missing'"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(
        error_message(&responses[1]).contains("cannot read layout 'nope.gds':"),
        "{}",
        error_message(&responses[1])
    );
    assert_eq!(error_code(&responses[2]), -32001);
    assert!(
        error_message(&responses[2]).contains("cannot read layout 'nope.oasis':"),
        "{}",
        error_message(&responses[2])
    );
    assert!(!root.join("missing.oasis").exists());
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
}

#[test]
fn malformed_layout_import_is_refused_and_stores_nothing() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    std::fs::write(root.join("bad.oasis"), b"not an oasis stream at all").unwrap();
    std::fs::write(root.join("bad.gds"), b"not a gds stream at all").unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                73,
                "layout.import",
                "{\"name\":\"bad-oasis\",\"format\":\"oasis\",\"path\":\"bad.oasis\"}",
            ),
            tool_call(
                74,
                "layout.import",
                "{\"name\":\"bad-gds\",\"format\":\"gds\",\"path\":\"bad.gds\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("invalid oasis layout 'bad.oasis':"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(
        error_message(&responses[1]).contains("invalid gds layout 'bad.gds':"),
        "{}",
        error_message(&responses[1])
    );
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
    assert!(LayoutStore::open(&root, "bad-oasis").is_err());
    assert!(LayoutStore::open(&root, "bad-gds").is_err());
}

#[test]
fn layout_import_and_export_require_an_active_project() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            tool_call(
                75,
                "layout.export",
                "{\"name\":\"chip\",\"format\":\"oasis\",\"path\":\"chip.oasis\"}",
            ),
            tool_call(
                76,
                "layout.import",
                "{\"name\":\"chip\",\"format\":\"gds\",\"path\":\"chip.gds\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32003);
}

#[test]
fn layout_export_def_writes_parseable_def_and_import_def_without_lef_is_refused_by_name() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let (stored, stored_revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(stored_revision, 1);
    let expected_def = DefDesign::from_layout(&stored).expect("stored layout to DEF");
    assert_eq!(expected_def.design, "chip");
    assert_eq!(expected_def.dbu_per_micron, 1000);
    assert_eq!(
        expected_def.die_area,
        Rect {
            min_x: 0,
            min_y: 0,
            max_x: 320,
            max_y: 50,
        }
    );
    assert_eq!(
        expected_def.components,
        vec![DefComponent {
            name: "leaf".to_string(),
            macro_name: "LEAF".to_string(),
            origin: (300, 0),
            orientation: Transform::R0,
        }]
    );
    assert!(expected_def.nets.is_empty());

    // Export as DEF to a project-relative path in a not-yet-existing
    // parent directory: parents are created and the DEF text written.
    let relativepath = "exports/nested/chip.def";
    let destination = root.join(relativepath);
    let arguments = format!("{{\"name\":\"chip\",\"format\":\"def\",\"path\":\"{relativepath}\"}}");
    let responses = serve(&server, &[tool_call(80, "layout.export", &arguments)]);
    let summary = structured(&responses[0]).clone();
    assert_eq!(summary.get("name").unwrap().as_str(), Some("chip"));
    assert_eq!(summary.get("format").unwrap().as_str(), Some("def"));
    assert_eq!(summary.get("path").unwrap().as_str(), Some(relativepath));
    assert_eq!(summary.get("top").unwrap().as_str(), Some("TOP"));
    assert_eq!(summary.get("revision").unwrap().as_i64(), Some(1));
    assert!(summary.get("cells").is_none(), "{summary:?}");

    let bytes = std::fs::read(&destination).unwrap();
    assert!(!bytes.is_empty());
    assert_eq!(
        summary.get("bytes").unwrap().as_i64(),
        Some(bytes.len() as i64)
    );
    // The file parses back to exactly the `from_layout` model.
    let parsed = parse_def(&String::from_utf8(bytes).unwrap()).expect("parse exported DEF");
    assert_eq!(parsed.design, "chip");
    assert_eq!(parsed.dbu_per_micron, 1000);
    assert_eq!(parsed.die_area, expected_def.die_area);
    assert_eq!(parsed.components, expected_def.components);
    assert_eq!(parsed, expected_def);

    // Re-exporting replaces an existing file, like oasis|gds.
    std::fs::write(&destination, b"junk").unwrap();
    let responses = serve(&server, &[tool_call(81, "layout.export", &arguments)]);
    assert_eq!(
        structured(&responses[0]).get("format").unwrap().as_str(),
        Some("def")
    );
    let reparsed = parse_def(&std::fs::read_to_string(&destination).expect("read re-exported DEF"))
        .expect("parse re-exported DEF");
    assert_eq!(reparsed, expected_def);

    // DEF import requires `lef`: even the file just exported is a named
    // invalid-parameter error without it, before any file is read (the
    // second call names a missing file, so it would be a cannot-read
    // execution error if a read were attempted), and nothing is stored.
    let responses = serve(
        &server,
        &[
            tool_call(
                82,
                "layout.import",
                "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"exports/nested/chip.def\"}",
            ),
            tool_call(
                83,
                "layout.import",
                "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"nope.def\"}",
            ),
        ],
    );
    for (index, response) in responses.iter().enumerate() {
        assert_eq!(error_code(response), -32602, "response {index}");
        let message = error_message(response);
        assert!(
            message.contains("layout.import --format def requires --lef"),
            "{message}"
        );
        assert!(message.contains("\"lef\" path"), "{message}");
        assert!(
            message.contains("DefDesign::to_layout converts against"),
            "{message}"
        );
    }
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
    assert!(LayoutStore::open(&root, "imported-def").is_err());

    // Exporting did not modify the stored layout.
    let (again, revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(again, stored);
}

#[test]
fn layout_export_and_import_unknown_format_errors_list_direction_formats() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                84,
                "layout.export",
                "{\"name\":\"chip\",\"format\":\"dxf\",\"path\":\"chip.dxf\"}",
            ),
            tool_call(
                85,
                "layout.import",
                "{\"name\":\"imported\",\"format\":\"lef\",\"path\":\"chip.lef\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(
        error_message(&responses[0])
            .contains("unknown layout format 'dxf'; expected 'oasis|gds|def'"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32602);
    assert!(
        error_message(&responses[1])
            .contains("unknown layout format 'lef'; expected 'oasis|gds|def'"),
        "{}",
        error_message(&responses[1])
    );
    // None of the rejected calls wrote anything.
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
    assert!(!root.join("chip.dxf").exists());
}

/// One-macro LEF fixture for DEF import: `metal1`/`metal2` routing,
/// `via1` cut, `VIA12`, and macro `INVX1` with one OBS rectangle on
/// `metal1`. Grammar shapes copied from the CLI/project LEF/DEF tests.
const DEF_IMPORT_LEF: &str = r#"VERSION 5.8 ;
BUSBITCHARS "[]" ;
DIVIDERCHAR "/" ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal1
LAYER metal2
  TYPE ROUTING ;
  WIDTH 0.20 ;
END metal2
LAYER via1
  TYPE CUT ;
  WIDTH 0.20 ;
END via1
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER metal2 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
MACRO INVX1
  CLASS CORE ;
  SIZE 1.0 BY 2.0 ;
  ORIGIN 0 0 ;
  OBS
    LAYER metal1 ;
    RECT 0.10 0.10 0.90 0.30 ;
  END
END INVX1
END LIBRARY
"#;

/// Matching DEF fixture: design `top`, one `INVX1` component, and
/// one routed net whose `metal1` run reaches `VIA12` at
/// `(3000, 2000)` before continuing on `metal2`.
const DEF_IMPORT_DEF: &str = r#"VERSION 5.8 ;
DIVIDERCHAR "/" ;
BUSBITCHARS "[]" ;
DESIGN top ;
UNITS DISTANCE MICRONS 1000 ;
DIEAREA ( 0 0 ) ( 10000 10000 ) ;
COMPONENTS 1 ;
  - U1 INVX1 + PLACED ( 1000 2000 ) N ;
END COMPONENTS
NETS 1 ;
  - n1 ( U1 A ) ( U1 Y ) + ROUTED metal1 ( 1000 2000 ) ( 3000 2000 ) VIA12 ( 3000 2000 ) metal2 ( 3000 2000 ) ( 3000 4000 ) ;
END NETS
END DESIGN
"#;

#[test]
fn layout_import_def_with_lef_stores_converted_layout_and_inspect_agrees() {
    let root = chip_project();
    std::fs::write(root.join("design.lef"), DEF_IMPORT_LEF).unwrap();
    std::fs::write(root.join("design.def"), DEF_IMPORT_DEF).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                90,
                "layout.import",
                "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\",\"lef\":\"design.lef\"}",
            ),
            tool_call(91, "layout.inspect", "{\"name\":\"imported-def\"}"),
        ],
    );
    let imported = structured(&responses[0]).clone();
    // `name` wins for the layout name; `to_layout` named the top cell
    // (and `top`) after the DEF design `top`, unchanged.
    assert_eq!(imported.get("name").unwrap().as_str(), Some("imported-def"));
    assert_eq!(imported.get("top").unwrap().as_str(), Some("top"));
    assert_eq!(imported.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(cell_counts(&imported, "INVX1"), (1, 0));
    assert_eq!(cell_counts(&imported, "top"), (2, 1));
    let layers: Vec<(i64, i64)> = imported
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
    assert_eq!(layers, [(1, 0), (2, 1)]);
    // The import summary is exactly the inspect summary of the stored layout.
    assert_eq!(structured(&responses[0]), structured(&responses[1]));

    // Reopened layout: macro cell OBS shapes, top instances, and routed
    // path shapes from `DefDesign::to_layout`.
    let (layout, revision) = LayoutStore::open(&root, "imported-def").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(layout.name, "imported-def");
    assert_eq!(layout.top, "top");
    assert!((layout.dbu_in_meters - 1e-9).abs() < 1e-18);

    let macro_cell = &layout.cells["INVX1"];
    assert_eq!(macro_cell.instances.len(), 0);
    assert_eq!(macro_cell.shapes.len(), 1);
    assert_eq!(macro_cell.shapes[0].layer, 1);
    assert_eq!(macro_cell.shapes[0].datatype, 0);
    assert_eq!(
        macro_cell.shapes[0].geometry,
        Geometry::Rectangle(Rect::new(100, 100, 900, 300).unwrap())
    );

    let top = &layout.cells["top"];
    assert_eq!(top.instances.len(), 1);
    assert_eq!(top.instances[0].name, "U1");
    assert_eq!(top.instances[0].cell, "INVX1");
    assert_eq!(top.instances[0].origin, (1000, 2000));
    assert_eq!(top.instances[0].transform, Transform::R0);
    assert_eq!(top.shapes.len(), 2);
    assert_eq!(
        top.shapes[0].geometry,
        Geometry::Path {
            points: vec![(1000, 2000), (3000, 2000)],
            width: 200,
        }
    );
    assert_eq!(top.shapes[0].layer, 1);
    assert_eq!(top.shapes[0].datatype, 0);
    assert_eq!(
        top.shapes[1].geometry,
        Geometry::Path {
            points: vec![(3000, 2000), (3000, 4000)],
            width: 200,
        }
    );
    assert_eq!(top.shapes[1].layer, 2);
    assert_eq!(top.shapes[1].datatype, 1);

    // A duplicate destination name is refused and leaves the stored
    // layout byte-for-byte unchanged at revision 1.
    let stored_file = LayoutStore::path(&root, "imported-def").unwrap();
    let before = std::fs::read(&stored_file).unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            92,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\",\"lef\":\"design.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("layout 'imported-def' already exists"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(std::fs::read(&stored_file).unwrap(), before);
    assert_eq!(LayoutStore::revision(&root, "imported-def").unwrap(), 1);
    assert_eq!(
        LayoutStore::list(&root).unwrap(),
        vec!["chip".to_string(), "imported-def".to_string()]
    );
}

#[test]
fn layout_import_def_round_trip_from_exported_def() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Export the stored `chip` layout as DEF through the MCP surface.
    let responses = serve(
        &server,
        &[tool_call(
            93,
            "layout.export",
            "{\"name\":\"chip\",\"format\":\"def\",\"path\":\"chip.def\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0]).get("format").unwrap().as_str(),
        Some("def")
    );

    // Import the exported DEF back under a new name, with a LEF declaring
    // the exported component's macro `LEAF`.
    std::fs::write(
        root.join("chip.lef"),
        "VERSION 5.8 ;\n\
         UNITS\n  DATABASE MICRONS 1000 ;\nEND UNITS\n\
         LAYER metal1\n  TYPE ROUTING ;\n  WIDTH 0.20 ;\nEND metal1\n\
         MACRO LEAF\n  CLASS CORE ;\n  SIZE 1.0 BY 1.0 ;\n  ORIGIN 0 0 ;\n\
         OBS\n    LAYER metal1 ;\n    RECT 0.0 0.0 1.0 1.0 ;\n  END\n\
         END LEAF\nEND LIBRARY\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[
            tool_call(
                94,
                "layout.import",
                "{\"name\":\"restored-def\",\"format\":\"def\",\"path\":\"chip.def\",\"lef\":\"chip.lef\"}",
            ),
            tool_call(95, "layout.inspect", "{\"name\":\"restored-def\"}"),
        ],
    );
    let restored = structured(&responses[0]).clone();
    assert_eq!(restored.get("name").unwrap().as_str(), Some("restored-def"));
    // The exported DEF design is the seeded layout name `chip`, which
    // `to_layout` uses for `top`; `name` renames only the layout name.
    assert_eq!(restored.get("top").unwrap().as_str(), Some("chip"));
    assert_eq!(restored.get("revision").unwrap().as_i64(), Some(1));
    assert_eq!(structured(&responses[0]), structured(&responses[1]));

    let (layout, revision) = LayoutStore::open(&root, "restored-def").unwrap();
    assert_eq!(revision, 1);
    assert_eq!(layout.name, "restored-def");
    assert_eq!(layout.top, "chip");
    let top = &layout.cells["chip"];
    assert_eq!(top.instances.len(), 1);
    assert_eq!(top.instances[0].name, "leaf");
    assert_eq!(top.instances[0].cell, "LEAF");
    assert_eq!(top.instances[0].origin, (300, 0));
    assert_eq!(top.instances[0].transform, Transform::R0);
    let leaf = &layout.cells["LEAF"];
    assert_eq!(leaf.shapes.len(), 1);
    assert_eq!(
        leaf.shapes[0].geometry,
        Geometry::Rectangle(Rect::new(0, 0, 1000, 1000).unwrap())
    );
}

#[test]
fn layout_import_def_discipline_and_named_failures_store_nothing() {
    let root = chip_project();
    std::fs::write(root.join("design.lef"), DEF_IMPORT_LEF).unwrap();
    std::fs::write(root.join("design.def"), DEF_IMPORT_DEF).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Missing `lef` for format `def` is an invalid-parameter error.
    let responses = serve(
        &server,
        &[tool_call(
            100,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(
        error_message(&responses[0]).contains("layout.import --format def requires --lef"),
        "{}",
        error_message(&responses[0])
    );
    assert!(error_message(&responses[0]).contains("\"lef\" path"));

    // `lef` with a non-DEF format is an invalid-parameter error, not ignored.
    for (id, format) in [(101, "gds"), (102, "oasis")] {
        let arguments = format!(
            "{{\"name\":\"imported-def\",\"format\":\"{format}\",\"path\":\"design.def\",\"lef\":\"design.lef\"}}"
        );
        let responses = serve(&server, &[tool_call(id, "layout.import", &arguments)]);
        assert_eq!(error_code(&responses[0]), -32602, "{format}");
        assert!(
            error_message(&responses[0]).contains("layout.import --lef requires --format def"),
            "{format}: {}",
            error_message(&responses[0])
        );
    }

    // A traversal `lef` path is rejected like any other layout path.
    let responses = serve(
        &server,
        &[tool_call(
            103,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\",\"lef\":\"../design.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(
        error_message(&responses[0]).contains("must not contain '..'"),
        "{}",
        error_message(&responses[0])
    );

    // A missing DEF input names the input as given.
    let responses = serve(
        &server,
        &[tool_call(
            104,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"missing.def\",\"lef\":\"design.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("cannot read layout 'missing.def':"),
        "{}",
        error_message(&responses[0])
    );

    // A missing LEF names the LEF path as given.
    let responses = serve(
        &server,
        &[tool_call(
            105,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\",\"lef\":\"missing.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("cannot read lef library 'missing.lef':"),
        "{}",
        error_message(&responses[0])
    );

    // Malformed DEF is a named invalid-def error carrying the parser's
    // line-numbered message.
    std::fs::write(
        root.join("bad.def"),
        "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( xx 10 ) ;\nEND DESIGN\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            106,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"bad.def\",\"lef\":\"design.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("invalid def layout 'bad.def':"),
        "{}",
        error_message(&responses[0])
    );
    assert!(error_message(&responses[0]).contains("invalid integer 'xx'"));

    // Malformed LEF is a named invalid-lef error carrying the parser's
    // line-numbered message.
    std::fs::write(
        root.join("bad.lef"),
        "LAYER metal1\n TYPE ROUTING ;\n WIDTH abc ;\nEND metal1\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            107,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\",\"lef\":\"bad.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("invalid lef library 'bad.lef':"),
        "{}",
        error_message(&responses[0])
    );
    assert!(error_message(&responses[0]).contains("invalid number 'abc'"));

    // An unknown macro parses as DEF but fails `to_layout` naming the
    // macro and component, and stores nothing.
    std::fs::write(
        root.join("ghost.def"),
        "DESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n\
         - U9 GHOST + PLACED ( 0 0 ) N ;\nEND COMPONENTS\nEND DESIGN\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            108,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"ghost.def\",\"lef\":\"design.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("invalid def layout 'ghost.def':"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[0]).contains("cannot convert using lef library 'design.lef'"),
        "{}",
        error_message(&responses[0])
    );
    assert!(error_message(&responses[0]).contains("unknown macro 'GHOST'"));
    assert!(error_message(&responses[0]).contains("component 'U9'"));

    // None of the rejected imports stored anything.
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
    assert!(LayoutStore::open(&root, "imported-def").is_err());
}
