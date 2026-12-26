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
    LibraryTechnologies, LinkKind, ProjectStore, Rect, TechnologyStore, Transform, ViewLink,
    ViewLinks, parse_def, parse_lef, read_gds, read_oasis,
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
        labels: Vec::new(),
        name: "LEAF".to_string(),
        shapes: vec![rect_shape(
            10,
            2,
            Rect::new(0, 0, 20, 10).expect("leaf rectangle"),
        )],
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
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
                labels: Vec::new(),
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

// --- `layout.import` DEF attached-technology fallback ---------------------
//
// Precedence for format `def` with no explicit `lef`: the
// workspace-attached stored technology
// (`<active>/.icstudio/workspace.json` `attachedTechnology`, the same
// record/session semantics `technology.attached` reads) supplies the
// LEF library; nothing attached keeps the requires-`lef` `-32602`.

/// Records `name` as the workspace-attached technology of `root`
/// (via `write_workspace_session`, the shared workspace-session
/// writer below).
fn attach_technology(root: &std::path::Path, name: &str) {
    write_workspace_session(root, &format!("{{\"attachedTechnology\":\"{name}\"}}"));
}

#[test]
fn layout_import_def_falls_back_to_attached_technology_identical_to_explicit_lef() {
    // Explicit-`lef` baseline in its own project.
    let explicit_root = chip_project();
    std::fs::write(explicit_root.join("design.lef"), DEF_IMPORT_LEF).unwrap();
    std::fs::write(explicit_root.join("design.def"), DEF_IMPORT_DEF).unwrap();
    let explicit_server = McpServer::new(explicit_root.clone(), Some(explicit_root.clone()));
    let responses = serve(
        &explicit_server,
        &[tool_call(
            200,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\",\"lef\":\"design.lef\"}",
        )],
    );
    let explicit_summary = structured(&responses[0]).clone();
    let (explicit_layout, explicit_revision) =
        LayoutStore::open(&explicit_root, "imported-def").unwrap();

    // Same DEF, no `lef` argument, the same LEF stored as technology
    // `demo` and attached in the workspace session.
    let root = chip_project();
    std::fs::write(root.join("design.def"), DEF_IMPORT_DEF).unwrap();
    TechnologyStore::save_new(&root, "demo", &parse_lef(DEF_IMPORT_LEF).unwrap()).unwrap();
    attach_technology(&root, "demo");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                201,
                "layout.import",
                "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\"}",
            ),
            tool_call(202, "layout.inspect", "{\"name\":\"imported-def\"}"),
        ],
    );
    // Identical to the explicit-`lef` result, summary and stored layout.
    assert_eq!(structured(&responses[0]), &explicit_summary);
    assert_eq!(structured(&responses[0]), structured(&responses[1]));
    let (layout, revision) = LayoutStore::open(&root, "imported-def").unwrap();
    assert_eq!(revision, explicit_revision);
    assert_eq!(layout, explicit_layout);
    // The fallback import records its technology in the new layout's
    // per-layout sidecar; the explicit-`lef` import never sets one.
    assert_eq!(
        LayoutStore::technology(&root, "imported-def").unwrap(),
        Some("demo".to_string())
    );
    assert_eq!(
        LayoutStore::technology(&explicit_root, "imported-def").unwrap(),
        None
    );

    // A conversion failure on the fallback path names the stored file
    // by its project-relative path, the string an explicit `lef`
    // pointing at the same stored file would carry, and stores
    // nothing.
    std::fs::write(
        root.join("ghost.def"),
        "DESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n\
         - U9 GHOST + PLACED ( 0 0 ) N ;\nEND COMPONENTS\nEND DESIGN\n",
    )
    .unwrap();
    let responses = serve(
        &server,
        &[tool_call(
            203,
            "layout.import",
            "{\"name\":\"ghost-import\",\"format\":\"def\",\"path\":\"ghost.def\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let message = error_message(&responses[0]);
    assert!(
        message.contains("invalid def layout 'ghost.def':"),
        "{message}"
    );
    assert!(
        message.contains("cannot convert using lef library '.icstudio/technology/demo.lef':"),
        "{message}"
    );
    assert!(message.contains("unknown macro 'GHOST'"), "{message}");
    assert_eq!(
        LayoutStore::list(&root).unwrap(),
        vec!["chip".to_string(), "imported-def".to_string()]
    );
    assert!(LayoutStore::open(&root, "ghost-import").is_err());
}

#[test]
fn layout_import_def_falls_back_after_technology_attach_tool() {
    // The DEF fallback consumer end to end through the headless
    // writers: `technology.attach` records the stored technology in
    // the workspace session, a DEF import with no explicit `lef` then
    // converts against it, and `technology.detach` clears the record
    // back to the requires-`lef` error.
    let root = chip_project();
    std::fs::write(root.join("design.def"), DEF_IMPORT_DEF).unwrap();
    TechnologyStore::save_new(&root, "demo", &parse_lef(DEF_IMPORT_LEF).unwrap()).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));

    let responses = serve(
        &server,
        &[
            tool_call(260, "technology.attach", "{\"name\":\"demo\"}"),
            tool_call(261, "technology.attached", "{}"),
        ],
    );
    let attached = structured(&responses[0]).clone();
    assert_eq!(
        attached.get("attached").and_then(|value| value.as_str()),
        Some("demo"),
        "{responses:?}"
    );
    assert_eq!(attached.get("exists"), Some(&JsonValue::Bool(true)));
    assert_eq!(structured(&responses[1]), &attached);

    // No explicit `lef`: the attached technology supplies the library.
    let responses = serve(
        &server,
        &[tool_call(
            262,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0]).get("name").unwrap().as_str(),
        Some("imported-def"),
        "{responses:?}"
    );
    let (_, revision) = LayoutStore::open(&root, "imported-def").unwrap();
    assert_eq!(revision, 1);
    // The fallback import also records the per-layout sidecar.
    assert_eq!(
        LayoutStore::technology(&root, "imported-def").unwrap(),
        Some("demo".to_string())
    );

    // Detaching clears the fallback: the same import without `lef` is
    // the requires-`lef` error again and stores nothing.
    let responses = serve(
        &server,
        &[
            tool_call(263, "technology.detach", "{}"),
            tool_call(
                264,
                "layout.import",
                "{\"name\":\"after-detach\",\"format\":\"def\",\"path\":\"design.def\"}",
            ),
        ],
    );
    assert_eq!(
        structured(&responses[0]).get("attached"),
        Some(&JsonValue::Null)
    );
    assert_eq!(error_code(&responses[1]), -32602, "{responses:?}");
    assert!(
        error_message(&responses[1]).contains("--format def requires --lef"),
        "{}",
        error_message(&responses[1])
    );
    assert!(LayoutStore::open(&root, "after-detach").is_err());
}

#[test]
fn layout_import_def_explicit_lef_beats_different_attached_technology() {
    let root = chip_project();
    std::fs::write(root.join("design.lef"), DEF_IMPORT_LEF).unwrap();
    std::fs::write(root.join("design.def"), DEF_IMPORT_DEF).unwrap();
    // A different stored technology: same macro/layers, but the OBS
    // rectangle differs, so a conversion against it is observable.
    let other_lef = DEF_IMPORT_LEF.replace("RECT 0.10 0.10 0.90 0.30", "RECT 0.0 0.0 0.50 0.50");
    assert_ne!(other_lef, DEF_IMPORT_LEF);
    TechnologyStore::save_new(&root, "other", &parse_lef(&other_lef).unwrap()).unwrap();
    attach_technology(&root, "other");
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Explicit `lef` wins over the (different) attached technology.
    let responses = serve(
        &server,
        &[tool_call(
            210,
            "layout.import",
            "{\"name\":\"explicit-wins\",\"format\":\"def\",\"path\":\"design.def\",\"lef\":\"design.lef\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0]).get("name").unwrap().as_str(),
        Some("explicit-wins"),
        "{responses:?}"
    );
    let (explicit_layout, _) = LayoutStore::open(&root, "explicit-wins").unwrap();
    assert_eq!(
        explicit_layout.cells["INVX1"].shapes[0].geometry,
        Geometry::Rectangle(Rect::new(100, 100, 900, 300).unwrap())
    );
    // An explicit-`lef` DEF import never sets the per-layout sidecar,
    // even with a (different) technology workspace-attached.
    assert_eq!(
        LayoutStore::technology(&root, "explicit-wins").unwrap(),
        None
    );

    // Without `lef`, the attached technology is used instead -- and
    // converts observably differently, proving the precedence above
    // was the explicit file, not a coincidence of fixtures.
    let responses = serve(
        &server,
        &[tool_call(
            211,
            "layout.import",
            "{\"name\":\"via-attached\",\"format\":\"def\",\"path\":\"design.def\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0]).get("name").unwrap().as_str(),
        Some("via-attached"),
        "{responses:?}"
    );
    let (attached_layout, _) = LayoutStore::open(&root, "via-attached").unwrap();
    assert_eq!(
        attached_layout.cells["INVX1"].shapes[0].geometry,
        Geometry::Rectangle(Rect::new(0, 0, 500, 500).unwrap())
    );
    // The fallback DEF import records the attached technology in the
    // new layout's per-layout sidecar.
    assert_eq!(
        LayoutStore::technology(&root, "via-attached").unwrap(),
        Some("other".to_string())
    );
}

#[test]
fn layout_import_def_attached_but_deleted_is_unknown_technology_and_stores_nothing() {
    let root = chip_project();
    std::fs::write(root.join("design.def"), DEF_IMPORT_DEF).unwrap();
    // Attached in the workspace session, but nothing stored under it.
    attach_technology(&root, "ghost");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            220,
            "layout.import",
            "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(error_message(&responses[0]), "unknown technology 'ghost'");
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
    assert!(LayoutStore::open(&root, "imported-def").is_err());
}

#[test]
fn layout_import_def_nothing_attached_keeps_requires_lef_error() {
    let root = chip_project();
    std::fs::write(root.join("design.def"), DEF_IMPORT_DEF).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let expected = "layout.import --format def requires --lef: format \"def\" requires a \
                    \"lef\" path (the LEF library DefDesign::to_layout converts against)";
    // No workspace file at all, and a workspace file whose
    // `attachedTechnology` is absent, null, or blank (the
    // `technology.attached` "nothing attached" shapes): the error is
    // byte-identical to the pre-fallback requires-`lef` message.
    let cases: [Option<&str>; 5] = [
        None,
        Some("{}"),
        Some("{\"attachedTechnology\":null}"),
        Some("{\"attachedTechnology\":\"\"}"),
        Some("{\"attachedTechnology\":\"  \"}"),
    ];
    for (index, text) in cases.iter().enumerate() {
        match text {
            Some(text) => write_workspace_session(&root, text),
            None => {
                let _ = std::fs::remove_file(root.join(".icstudio").join("workspace.json"));
            }
        }
        let responses = serve(
            &server,
            &[tool_call(
                230 + index as u64,
                "layout.import",
                "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\"}",
            )],
        );
        assert_eq!(
            error_code(&responses[0]),
            -32602,
            "case {index}: {responses:?}"
        );
        assert_eq!(error_message(&responses[0]), expected, "case {index}");
    }
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
    assert!(LayoutStore::open(&root, "imported-def").is_err());
}

#[test]
fn layout_import_def_malformed_attached_workspace_is_named_execution_error() {
    let root = chip_project();
    std::fs::write(root.join("design.def"), DEF_IMPORT_DEF).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // The extraction is shared with `technology.attached`, so a
    // malformed workspace file fails the same way (`-32001`, the
    // workspace loader's wording) instead of falling through to the
    // requires-`lef` error or silently importing.
    for (index, (text, needle)) in [
        (
            "{\"attachedTechnology\":7}",
            "attachedTechnology is not a string",
        ),
        ("{ broken", "invalid workspace JSON"),
        ("[1, 2]", "workspace is not an object"),
    ]
    .iter()
    .enumerate()
    {
        write_workspace_session(&root, text);
        let responses = serve(
            &server,
            &[tool_call(
                240 + index as u64,
                "layout.import",
                "{\"name\":\"imported-def\",\"format\":\"def\",\"path\":\"design.def\"}",
            )],
        );
        assert_eq!(
            error_code(&responses[0]),
            -32001,
            "case {index}: {responses:?}"
        );
        assert!(
            error_message(&responses[0]).contains(needle),
            "case {index}"
        );
    }
    assert_eq!(LayoutStore::list(&root).unwrap(), vec!["chip".to_string()]);
    assert!(LayoutStore::open(&root, "imported-def").is_err());
}

#[test]
fn layout_import_gds_never_consults_attached_technology() {
    let root = chip_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // A valid GDS file to import, produced by exporting `chip`.
    let responses = serve(
        &server,
        &[tool_call(
            250,
            "layout.export",
            "{\"name\":\"chip\",\"format\":\"gds\",\"path\":\"chip.gds\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0]).get("format").unwrap().as_str(),
        Some("gds"),
        "{responses:?}"
    );

    // An attached-but-deleted technology does not affect GDS import.
    attach_technology(&root, "ghost");
    let responses = serve(
        &server,
        &[tool_call(
            251,
            "layout.import",
            "{\"name\":\"gds-imported\",\"format\":\"gds\",\"path\":\"chip.gds\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0]).get("name").unwrap().as_str(),
        Some("gds-imported"),
        "{responses:?}"
    );
    assert_eq!(
        structured(&responses[0]).get("revision").unwrap().as_i64(),
        Some(1)
    );

    // `lef` with `gds` is still rejected exactly as before.
    let responses = serve(
        &server,
        &[tool_call(
            252,
            "layout.import",
            "{\"name\":\"gds-with-lef\",\"format\":\"gds\",\"path\":\"chip.gds\",\"lef\":\"chip.lef\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("layout.import --lef requires --format def"),
        "{}",
        error_message(&responses[0])
    );
    assert!(LayoutStore::open(&root, "gds-with-lef").is_err());

    // Even a malformed workspace session file is never read: GDS
    // import succeeds unchanged (the extraction is not consulted).
    write_workspace_session(&root, "{ broken");
    let responses = serve(
        &server,
        &[tool_call(
            253,
            "layout.import",
            "{\"name\":\"gds-imported-2\",\"format\":\"gds\",\"path\":\"chip.gds\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0]).get("name").unwrap().as_str(),
        Some("gds-imported-2"),
        "{responses:?}"
    );
    assert_eq!(
        LayoutStore::list(&root).unwrap(),
        vec![
            "chip".to_string(),
            "gds-imported".to_string(),
            "gds-imported-2".to_string()
        ]
    );
}

// --- `layout.route` -------------------------------------------------------
//
// Fixtures adapt the CLI `layout route` fixtures (same names and
// geometry): `route_single_*` has two pads under the instance named
// after net `out` with a layer-1 obstacle between them, so the
// terminal-shape-derived stack is the single layer 1; `route_all_*` is
// the crossing `aaa`/`bbb` layout with the single-pad `solo` leaf.
// `route_layer_layout` keeps the pads on layer 10 so the default
// stack routes straight across, and selecting layer 1 (the `layer`
// argument tests) puts the obstacle on `stack[0]`.

fn route_rectangle(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    rect_shape(1, 0, Rect::new(min_x, min_y, max_x, max_y).unwrap())
}

fn route_single_layout() -> Layout {
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "LEAF".to_string(),
        shapes: vec![
            route_rectangle(0, 0, 100, 100),
            route_rectangle(400, 0, 500, 100),
        ],
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: vec![route_rectangle(200, -100, 300, 200)],
        instances: vec![Instance {
            name: "out".to_string(),
            cell: "LEAF".to_string(),
            origin: (0, 0),
            transform: Transform::R0,
        }],
    };
    Layout {
        name: "route".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: [("LEAF".to_string(), leaf), ("TOP".to_string(), top)]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
    }
}

/// CLI/GUI `route_layout(false)` geometry: two pads on layer 10/0
/// under the instance named `out` (centres (50, 50) and (450, 50)),
/// with a layer-1/0 obstacle between them in TOP. The default
/// stack is 10-first and routes straight across on layer 10;
/// selecting layer 1 puts the obstacle on `stack[0]`.
fn route_layer_layout() -> Layout {
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "LEAF".to_string(),
        shapes: vec![
            rect_shape(10, 0, Rect::new(0, 0, 100, 100).unwrap()),
            rect_shape(10, 0, Rect::new(400, 0, 500, 100).unwrap()),
        ],
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: vec![rect_shape(1, 0, Rect::new(200, -100, 300, 200).unwrap())],
        instances: vec![Instance {
            name: "out".to_string(),
            cell: "LEAF".to_string(),
            origin: (0, 0),
            transform: Transform::R0,
        }],
    };
    Layout {
        name: "route".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: [("LEAF".to_string(), leaf), ("TOP".to_string(), top)]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
    }
}

fn route_single_schematic() -> icstudio_schematic::Schematic {
    use icstudio_schematic::{DeviceKind, Instance as SchematicInstance, Schematic};
    let r1 = SchematicInstance::primitive(
        "R1",
        DeviceKind::Resistor,
        vec!["out".into(), "gnd".into()],
        "10k",
    )
    .expect("R1");
    let r2 = SchematicInstance::primitive(
        "R2",
        DeviceKind::Resistor,
        vec!["out".into(), "gnd".into()],
        "20k",
    )
    .expect("R2");
    Schematic::new("probe")
        .expect("schematic")
        .with_instance(r1)
        .expect("add R1")
        .with_instance(r2)
        .expect("add R2")
}

/// GUI `route_all_layout`: crossing nets `aaa` (horizontal) and `bbb`
/// (vertical) walled in by TOP rectangles, plus the single-pad `solo`
/// leaf. Pad centres are exact multiples of the 50-DBU routing grid.
fn route_all_layout() -> Layout {
    let leaf_a = LayoutCell {
        labels: Vec::new(),
        name: "LEAF_A".to_string(),
        shapes: vec![
            route_rectangle(-250, -50, -150, 50),
            route_rectangle(650, -50, 750, 50),
        ],
        instances: Vec::new(),
    };
    let leaf_b = LayoutCell {
        labels: Vec::new(),
        name: "LEAF_B".to_string(),
        shapes: vec![
            route_rectangle(200, -450, 300, -350),
            route_rectangle(200, 350, 300, 450),
        ],
        instances: Vec::new(),
    };
    let leaf_solo = LayoutCell {
        labels: Vec::new(),
        name: "LEAF_SOLO".to_string(),
        shapes: vec![route_rectangle(950, -450, 1050, -350)],
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: vec![
            route_rectangle(-300, -550, -250, 550),
            route_rectangle(750, -550, 800, 550),
            route_rectangle(-300, -550, 800, -500),
            route_rectangle(-300, 500, 800, 550),
        ],
        instances: vec![
            Instance {
                name: "aaa".to_string(),
                cell: "LEAF_A".to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            },
            Instance {
                name: "bbb".to_string(),
                cell: "LEAF_B".to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            },
            Instance {
                name: "solo".to_string(),
                cell: "LEAF_SOLO".to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            },
        ],
    };
    Layout {
        name: "routeall".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: [
            ("LEAF_A".to_string(), leaf_a),
            ("LEAF_B".to_string(), leaf_b),
            ("LEAF_SOLO".to_string(), leaf_solo),
            ("TOP".to_string(), top),
        ]
        .into_iter()
        .collect::<BTreeMap<_, _>>(),
    }
}

fn route_all_schematic() -> icstudio_schematic::Schematic {
    use icstudio_schematic::{DeviceKind, Instance as SchematicInstance, Schematic};
    let r1 = SchematicInstance::primitive(
        "R1",
        DeviceKind::Resistor,
        vec!["aaa".into(), "bbb".into()],
        "10k",
    )
    .expect("R1");
    let r2 = SchematicInstance::primitive(
        "R2",
        DeviceKind::Resistor,
        vec!["bbb".into(), "aaa".into()],
        "20k",
    )
    .expect("R2");
    let r3 = SchematicInstance::primitive(
        "R3",
        DeviceKind::Resistor,
        vec!["solo".into(), "aaa".into()],
        "30k",
    )
    .expect("R3");
    Schematic::new("routeall")
        .expect("schematic")
        .with_instance(r1)
        .expect("add R1")
        .with_instance(r2)
        .expect("add R2")
        .with_instance(r3)
        .expect("add R3")
}

/// A project root with `layout` and `schematic` each stored at revision 1.
fn layout_route_project(layout: &Layout, schematic: &icstudio_schematic::Schematic) -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "layout-route-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    assert_eq!(LayoutStore::save_at(&root, 0, layout).unwrap(), 1);
    icstudio_schematic::SchematicStore::save(&root, 0, schematic).unwrap();
    root
}

fn route_string_array(value: &JsonValue) -> Vec<String> {
    value
        .as_array()
        .expect("JSON array")
        .iter()
        .map(|entry| entry.as_str().expect("JSON string").to_string())
        .collect()
}

/// Routed path segments (`(points, width)`) of a TOP cell's shapes from
/// index `from`, panicking on any non-path shape.
fn route_path_segments(shapes: &[LayoutShape]) -> Vec<(Vec<(i64, i64)>, i64)> {
    shapes
        .iter()
        .map(|shape| match &shape.geometry {
            Geometry::Path { points, width } => (points.clone(), *width),
            other => panic!("route segment is not a path: {other:?}"),
        })
        .collect()
}

#[test]
fn layout_route_net_commits_one_revision_with_default_width() {
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // No numeric options: the CLI/GUI defaults apply (width 20).
    let responses = serve(
        &server,
        &[tool_call(
            200,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(reported.get("layout").unwrap().as_str(), Some("route"));
    assert_eq!(reported.get("schematic").unwrap().as_str(), Some("probe"));
    assert_eq!(reported.get("mode").unwrap().as_str(), Some("net"));
    assert_eq!(reported.get("net").unwrap().as_str(), Some("out"));
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["out"]
    );
    assert_eq!(
        route_string_array(reported.get("skipped").expect("skipped")),
        Vec::<String>::new()
    );
    assert_eq!(reported.get("failed").unwrap().as_array().unwrap().len(), 0);
    assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
    assert_eq!(reported.get("shapesAdded").unwrap().as_i64(), Some(3));

    // Verified from disk: exactly one new revision, carrying the
    // three-run detour on layer 1 at the default width 20.
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 2, "routing commits exactly one revision");
    let top = &on_disk.cells["TOP"];
    assert_eq!(top.shapes.len(), 4, "obstacle plus three route runs");
    assert_eq!(
        top.shapes[0].geometry,
        route_rectangle(200, -100, 300, 200).geometry
    );
    for shape in &top.shapes[1..] {
        assert_eq!(
            (shape.layer, shape.datatype),
            (1, 0),
            "on the terminal layer"
        );
    }
    let segments = route_path_segments(&top.shapes[1..]);
    let mut points: Vec<(i64, i64)> = Vec::new();
    for (segment, width) in &segments {
        assert_eq!(*width, 20, "the default width with no options typed");
        assert_eq!(segment.len(), 2, "one straight run per segment");
        points.extend(segment.iter().copied());
    }
    assert!(
        points.contains(&(50, 50)),
        "first snapped terminal: {points:?}"
    );
    assert!(
        points.contains(&(450, 50)),
        "second snapped terminal: {points:?}"
    );
    assert!(
        points.iter().any(|point| point.1 >= 250 || point.1 <= -150),
        "route detours north or south of the obstacle: {points:?}"
    );
}

#[test]
fn layout_route_all_ripup_routes_both_nets_in_one_revision() {
    let root = layout_route_project(&route_all_layout(), &route_all_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            201,
            "layout.route",
            "{\"layout\":\"routeall\",\"schematic\":\"routeall\",\"all\":true,\"ripup\":3}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(reported.get("layout").unwrap().as_str(), Some("routeall"));
    assert_eq!(
        reported.get("schematic").unwrap().as_str(),
        Some("routeall")
    );
    assert_eq!(reported.get("mode").unwrap().as_str(), Some("all"));
    assert!(
        reported.get("net").is_none(),
        "the net member is single-mode only: {reported:?}"
    );
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["aaa", "bbb"]
    );
    assert_eq!(
        route_string_array(reported.get("skipped").expect("skipped")),
        ["solo"]
    );
    assert_eq!(reported.get("failed").unwrap().as_array().unwrap().len(), 0);
    assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));

    // Verified from disk: one revision, both nets' shapes.
    let (on_disk, revision) = LayoutStore::open(&root, "routeall").unwrap();
    assert_eq!(revision, 2, "routing commits exactly one revision");
    let routed = &on_disk.cells["TOP"].shapes[4..];
    assert!(!routed.is_empty(), "route shapes were committed");
    assert_eq!(
        reported.get("shapesAdded").unwrap().as_i64(),
        Some(routed.len() as i64)
    );
    let mut segments: Vec<Vec<(i64, i64)>> = Vec::new();
    let mut endpoints: std::collections::BTreeSet<(i64, i64)> = std::collections::BTreeSet::new();
    for shape in routed {
        assert_eq!((shape.layer, shape.datatype), (1, 0));
        let (points, width) = route_path_segments(std::slice::from_ref(shape))
            .into_iter()
            .next()
            .expect("one segment");
        assert_eq!(width, 20, "the default width");
        assert_eq!(points.len(), 2, "one straight run per segment");
        endpoints.extend(points.iter().copied());
        segments.push(points);
    }
    // `bbb` routed straight -- only possible after rip-up removed the
    // straight `aaa` wire that blocked it.
    assert!(
        segments.iter().any(|points| {
            (points[0] == (250, -400) && points[1] == (250, 400))
                || (points[0] == (250, 400) && points[1] == (250, -400))
        }),
        "bbb straight vertical run: {segments:?}"
    );
    for terminal in [(-200, 0), (700, 0), (250, -400), (250, 400)] {
        assert!(
            endpoints.contains(&terminal),
            "terminal {terminal:?}: {endpoints:?}"
        );
    }
    assert!(
        endpoints.iter().any(|point| point.1.abs() == 450),
        "aaa detour lane: {endpoints:?}"
    );
    for points in &segments {
        let crosses = points[0].1 == 0
            && points[1].1 == 0
            && points[0].0.min(points[1].0) < 250
            && points[0].0.max(points[1].0) > 250;
        assert!(!crosses, "aaa must not cross bbb at y=0: {points:?}");
    }
}

#[test]
fn layout_route_unknown_net_and_single_terminal_error_without_a_revision() {
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            202,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"missingnet\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("layout route: net 'missingnet'"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[0]).contains("found 0"),
        "{}",
        error_message(&responses[0])
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "no revision change on the named error");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");

    // A net with exactly one associated shape centre is the found-1
    // form of the same named error, in single mode.
    let root = layout_route_project(&route_all_layout(), &route_all_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            203,
            "layout.route",
            "{\"layout\":\"routeall\",\"schematic\":\"routeall\",\"net\":\"solo\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("layout route: net 'solo'"),
        "{}",
        error_message(&responses[0])
    );
    assert!(error_message(&responses[0]).contains("found 1"));
    let (_, revision) = LayoutStore::open(&root, "routeall").unwrap();
    assert_eq!(revision, 1, "no revision change on a single-terminal net");
}

#[test]
fn layout_route_bad_options_are_invalid_params_and_never_write() {
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let cases: Vec<(u64, &str, &str)> = vec![
        // Neither net nor all.
        (
            210,
            "{\"layout\":\"route\",\"schematic\":\"probe\"}",
            "exactly one",
        ),
        // Both net and all.
        (
            211,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"all\":true}",
            "not both",
        ),
        // Width 0 (positive bound), a float, and a string.
        (
            212,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"width\":0}",
            "'width'",
        ),
        (
            213,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"width\":1.5}",
            "'width'",
        ),
        (
            214,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"width\":\"20\"}",
            "'width'",
        ),
        // Clearance 0 and grid 0 (positive bounds).
        (
            215,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"clearance\":0}",
            "'clearance'",
        ),
        (
            216,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"grid\":0}",
            "'grid'",
        ),
        // Negative viaCost and ripup (non-negative bounds).
        (
            217,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"viaCost\":-1}",
            "'viaCost'",
        ),
        (
            218,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"ripup\":-1}",
            "'ripup'",
        ),
        // A float grid and a mistyped `all`.
        (
            219,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"grid\":1.5}",
            "'grid'",
        ),
        (
            220,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"all\":\"yes\"}",
            "'all'",
        ),
    ];
    let requests: Vec<String> = cases
        .iter()
        .map(|(id, arguments, _)| tool_call(*id, "layout.route", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for ((_, _, expected), response) in cases.iter().zip(responses.iter()) {
        assert_eq!(
            error_code(response),
            -32602,
            "response for '{expected}': {response:?}"
        );
        assert!(
            error_message(response).contains(expected),
            "expected '{expected}' in: {}",
            error_message(response)
        );
    }
    // Nothing was committed by any of the invalid-parameter failures.
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "no revision change on invalid parameters");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
}

#[test]
fn layout_route_unknown_layout_and_schematic_are_named_execution_errors() {
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(
                230,
                "layout.route",
                "{\"layout\":\"missinglayout\",\"schematic\":\"probe\",\"net\":\"out\"}",
            ),
            tool_call(
                231,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"missing\",\"net\":\"out\"}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    assert!(
        error_message(&responses[0]).contains("unknown layout 'missinglayout'"),
        "{}",
        error_message(&responses[0])
    );
    assert!(
        error_message(&responses[0]).contains("available: route"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(error_code(&responses[1]), -32001);
    assert!(
        error_message(&responses[1]).contains("unknown schematic 'missing'"),
        "{}",
        error_message(&responses[1])
    );
    assert!(
        error_message(&responses[1]).contains("available: probe"),
        "{}",
        error_message(&responses[1])
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "no revision change on named errors");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
}

#[test]
fn layout_route_requires_an_active_project_after_argument_validation() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            // Valid arguments: the missing active project is reported.
            tool_call(
                240,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
            ),
            // Invalid arguments win over the missing active project:
            // width 0 is -32602 even with no project configured.
            tool_call(
                241,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"width\":0}",
            ),
            // Both net and all is likewise -32602 before -32003.
            tool_call(
                242,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"all\":true}",
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32602);
    assert!(error_message(&responses[1]).contains("'width'"));
    assert_eq!(error_code(&responses[2]), -32602);
    assert!(error_message(&responses[2]).contains("not both"));
}

#[test]
fn layout_route_layer_selects_stack_zero_and_commits_one_revision() {
    // Each case runs in its own fresh project over
    // `route_layer_layout` (pads on 10/0, obstacle on 1/0): default
    // routes straight on layer 10; `layer:"1"` and `layer:"1/0"`
    // put the obstacle on `stack[0]`, so the committed route
    // carries layer-1 shapes and both terminals.
    let cases: Vec<(u64, &str, bool)> = vec![
        (
            260,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
            false,
        ),
        (
            261,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1\"}",
            true,
        ),
        (
            262,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\"}",
            true,
        ),
    ];
    for (id, arguments, selected) in &cases {
        let root = layout_route_project(&route_layer_layout(), &route_single_schematic());
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(&server, &[tool_call(*id, "layout.route", arguments)]);
        let reported = structured(&responses[0]).clone();
        assert_eq!(
            route_string_array(reported.get("routed").expect("routed")),
            ["out"],
            "{arguments}: {reported:?}"
        );
        assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));

        // Verified from disk: exactly one new revision.
        let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
        assert_eq!(revision, 2, "{arguments}: routing commits one revision");
        let top = &on_disk.cells["TOP"];
        assert!(top.shapes.len() > 1, "{arguments}: route committed");
        let routed = &top.shapes[1..];
        assert_eq!(
            reported.get("shapesAdded").unwrap().as_i64(),
            Some(routed.len() as i64),
            "{arguments}: shapesAdded counts the committed shapes"
        );
        if *selected {
            assert!(
                routed
                    .iter()
                    .any(|shape| (shape.layer, shape.datatype) == (1, 0)),
                "{arguments}: selected layer 1 shapes committed: {routed:?}"
            );
            let mut points: Vec<(i64, i64)> = Vec::new();
            for shape in routed {
                assert_eq!(shape.datatype, 0, "{arguments}: {shape:?}");
                if let Geometry::Path { points: pts, width } = &shape.geometry {
                    assert_eq!(*width, 20, "{arguments}: default width");
                    points.extend(pts.iter().copied());
                }
            }
            assert!(
                points.contains(&(50, 50)) && points.contains(&(450, 50)),
                "{arguments}: both terminals routed: {points:?} in {routed:?}"
            );
        } else {
            for shape in routed {
                assert_eq!(
                    (shape.layer, shape.datatype),
                    (10, 0),
                    "{arguments}: on the first terminal shape's layer: {shape:?}"
                );
            }
            let segments = route_path_segments(routed);
            assert_eq!(
                segments,
                vec![(vec![(50, 50), (450, 50)], 20)],
                "{arguments}: straight across on layer 10"
            );
        }
    }
}

#[test]
fn layout_route_absent_layer_is_named_execution_error_and_never_writes() {
    let root = layout_route_project(&route_layer_layout(), &route_single_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let cases: Vec<(u64, &str, &str)> = vec![
        (
            270,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"99\"}",
            "layout route: layer 99 is absent from layout 'route'",
        ),
        (
            271,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"99/0\"}",
            "layout route: layer 99/0 is absent from layout 'route'",
        ),
        // Layer 1 is present (datatype 0) but pair 1/99 is not: the
        // GUI exact-pair check.
        (
            272,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/99\"}",
            "layout route: layer 1/99 is absent from layout 'route'",
        ),
    ];
    let requests: Vec<String> = cases
        .iter()
        .map(|(id, arguments, _)| tool_call(*id, "layout.route", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for ((_, _, expected), response) in cases.iter().zip(responses.iter()) {
        assert_eq!(error_code(response), -32001, "{response:?}");
        assert!(
            error_message(response).contains(expected),
            "expected '{expected}' in: {}",
            error_message(response)
        );
        assert!(
            error_message(response).contains("no routing stack including it can be built"),
            "{}",
            error_message(response)
        );
        assert!(
            error_message(response).contains("present: 1/0, 10/0"),
            "{}",
            error_message(response)
        );
    }
    // Nothing was routed or written by any absent selection.
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "no revision change on absent selections");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
}

#[test]
fn layout_route_malformed_layer_is_invalid_param_and_never_writes() {
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // (id, arguments, expected substring naming the field / value)
    let cases: Vec<(u64, &str, &str)> = vec![
        (
            280,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"abc\"}",
            "found 'abc'",
        ),
        (
            281,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/\"}",
            "found '1/'",
        ),
        (
            282,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"/1\"}",
            "found '/1'",
        ),
        (
            283,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/2/3\"}",
            "found '1/2/3'",
        ),
        (
            284,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"-1\"}",
            "found '-1'",
        ),
        (
            285,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/-1\"}",
            "found '1/-1'",
        ),
        (
            286,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1.5\"}",
            "found '1.5'",
        ),
        (
            287,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"65536\"}",
            "found '65536'",
        ),
        (
            288,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"\"}",
            "found ''",
        ),
        // Non-string values are `-32602` naming the field.
        (
            289,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":1}",
            "'layer' must be a string",
        ),
        (
            290,
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":true}",
            "'layer' must be a string",
        ),
    ];
    let requests: Vec<String> = cases
        .iter()
        .map(|(id, arguments, _)| tool_call(*id, "layout.route", arguments))
        .collect();
    let responses = serve(&server, &requests);
    for ((_, _, expected), response) in cases.iter().zip(responses.iter()) {
        assert_eq!(error_code(response), -32602, "{response:?}");
        assert!(
            error_message(response).contains("'layer'"),
            "field not named: {}",
            error_message(response)
        );
        assert!(
            error_message(response).contains(expected),
            "expected '{expected}' in: {}",
            error_message(response)
        );
    }
    // A malformed `layer` is `-32602` even with no active project:
    // argument validation precedes the `-32003` check.
    let unconfigured = McpServer::new(unique_temp(), None);
    let responses = serve(
        &unconfigured,
        &[tool_call(
            291,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"abc\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert!(error_message(&responses[0]).contains("'layer'"));
    // Nothing was committed by any malformed-layer failure.
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "no revision change on malformed layer values");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
}

#[test]
fn layout_route_session_lsw_active_layer_selects_stack_zero() {
    // Session pair 1/0 over `route_layer_layout` (pads on 10/0,
    // obstacle on 1/0): like explicit `layer:"1"`, the obstacle is
    // on `stack[0]`, so committed route shapes carry layer 1 and
    // both terminals. An extra key inside the session object is
    // ignored (extraction-only). Absent/null `lswActiveLayer` is
    // the legacy derivation: straight across on layer 10.
    let selected_cases: Vec<(u64, &str)> = vec![
        (400, "{\"lswActiveLayer\":{\"layer\":1,\"datatype\":0}}"),
        (
            401,
            "{\"lswActiveLayer\":{\"layer\":1,\"datatype\":0,\"label\":\"metal1\"}}",
        ),
    ];
    for (id, session) in &selected_cases {
        let root = layout_route_project(&route_layer_layout(), &route_single_schematic());
        write_workspace_session(&root, session);
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                *id,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
            )],
        );
        let reported = structured(&responses[0]).clone();
        assert_eq!(
            route_string_array(reported.get("routed").expect("routed")),
            ["out"],
            "{session}: {reported:?}"
        );
        assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
        let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
        assert_eq!(revision, 2, "{session}: routing commits one revision");
        let routed = &on_disk.cells["TOP"].shapes[1..];
        assert!(
            routed
                .iter()
                .any(|shape| (shape.layer, shape.datatype) == (1, 0)),
            "{session}: session layer 1 shapes committed: {routed:?}"
        );
        let mut points: Vec<(i64, i64)> = Vec::new();
        for shape in routed {
            assert_eq!(shape.datatype, 0, "{session}: {shape:?}");
            if let Geometry::Path { points: pts, width } = &shape.geometry {
                assert_eq!(*width, 20, "{session}: default width");
                points.extend(pts.iter().copied());
            }
        }
        assert!(
            points.contains(&(50, 50)) && points.contains(&(450, 50)),
            "{session}: both terminals routed: {points:?} in {routed:?}"
        );
    }
    // Absent key and explicit null: legacy byte-identical routing
    // (straight across on the first terminal's layer 10).
    for (id, session) in [(402_u64, "{}"), (403, "{\"lswActiveLayer\":null}")] {
        let root = layout_route_project(&route_layer_layout(), &route_single_schematic());
        write_workspace_session(&root, session);
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                id,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
            )],
        );
        let reported = structured(&responses[0]).clone();
        assert_eq!(
            route_string_array(reported.get("routed").expect("routed")),
            ["out"],
            "{session}: {reported:?}"
        );
        let (on_disk, _) = LayoutStore::open(&root, "route").unwrap();
        let routed = &on_disk.cells["TOP"].shapes[1..];
        for shape in routed {
            assert_eq!(
                (shape.layer, shape.datatype),
                (10, 0),
                "{session}: legacy first-terminal layer: {shape:?}"
            );
        }
        assert_eq!(
            route_path_segments(routed),
            vec![(vec![(50, 50), (450, 50)], 20)],
            "{session}: straight across on layer 10, exactly as without a session file"
        );
    }
}

#[test]
fn layout_route_explicit_layer_beats_session_and_ignores_malformed_session() {
    // Explicit `layer` present: the session rung is never consulted.
    // (id, session file, arguments, selected layer 1?)
    let cases: Vec<(u64, &str, &str, bool)> = vec![
        // Explicit 10 beats a valid session pair 1/0: straight on 10.
        (
            410,
            "{\"lswActiveLayer\":{\"layer\":1,\"datatype\":0}}",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"10\"}",
            false,
        ),
        // Malformed session (a string) ignored under explicit `1`.
        (
            411,
            "{\"lswActiveLayer\":\"bogus\"}",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1\"}",
            true,
        ),
        // Malformed session (out of u16 range) ignored under `1/0`.
        (
            412,
            "{\"lswActiveLayer\":{\"layer\":70000,\"datatype\":0}}",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\"}",
            true,
        ),
    ];
    for (id, session, arguments, selected) in &cases {
        let root = layout_route_project(&route_layer_layout(), &route_single_schematic());
        write_workspace_session(&root, session);
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(&server, &[tool_call(*id, "layout.route", arguments)]);
        let reported = structured(&responses[0]).clone();
        assert_eq!(
            route_string_array(reported.get("routed").expect("routed")),
            ["out"],
            "{session} + {arguments}: {reported:?}"
        );
        assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
        let (on_disk, _) = LayoutStore::open(&root, "route").unwrap();
        let routed = &on_disk.cells["TOP"].shapes[1..];
        if *selected {
            assert!(
                routed
                    .iter()
                    .any(|shape| (shape.layer, shape.datatype) == (1, 0)),
                "{session} + {arguments}: explicit layer 1 shapes: {routed:?}"
            );
        } else {
            assert_eq!(
                route_path_segments(routed),
                vec![(vec![(50, 50), (450, 50)], 20)],
                "{session} + {arguments}: explicit layer 10 straight across"
            );
        }
    }
}

#[test]
fn layout_route_session_pair_absent_is_named_error_and_never_writes() {
    let root = layout_route_project(&route_layer_layout(), &route_single_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    // Whole pair absent, and layer present with another datatype:
    // the session pair must exist exactly, like an explicit pair.
    for (id, session, pair) in [
        (
            420_u64,
            "{\"lswActiveLayer\":{\"layer\":99,\"datatype\":0}}",
            "99/0",
        ),
        (
            421,
            "{\"lswActiveLayer\":{\"layer\":1,\"datatype\":99}}",
            "1/99",
        ),
    ] {
        write_workspace_session(&root, session);
        let responses = serve(
            &server,
            &[tool_call(
                id,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
            )],
        );
        assert_eq!(
            error_code(&responses[0]),
            -32001,
            "{session}: {responses:?}"
        );
        assert!(
            error_message(&responses[0]).contains(&format!(
                "layout route: layer {pair} is absent from layout 'route'"
            )),
            "{session}: {}",
            error_message(&responses[0])
        );
        assert!(
            error_message(&responses[0]).contains("(selected by workspace session lswActiveLayer)"),
            "{session}: session provenance: {}",
            error_message(&responses[0])
        );
        assert!(
            error_message(&responses[0]).contains("no routing stack including it can be built"),
            "{session}: {}",
            error_message(&responses[0])
        );
        assert!(
            error_message(&responses[0]).contains("present: 1/0, 10/0"),
            "{session}: {}",
            error_message(&responses[0])
        );
    }
    // Nothing was routed or written by any absent session pair.
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "no revision change on absent session pairs");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
}

#[test]
fn layout_route_malformed_session_is_named_error_and_never_writes() {
    let cases: Vec<(&str, &str)> = vec![
        (
            "{\"lswActiveLayer\":\"1/0\"}",
            "lswActiveLayer is not an object",
        ),
        ("{\"lswActiveLayer\":7}", "lswActiveLayer is not an object"),
        (
            "{\"lswActiveLayer\":{\"datatype\":0}}",
            "lswActiveLayer is missing layer",
        ),
        (
            "{\"lswActiveLayer\":{\"layer\":1}}",
            "lswActiveLayer is missing datatype",
        ),
        (
            "{\"lswActiveLayer\":{\"layer\":\"1\",\"datatype\":0}}",
            "lswActiveLayer.layer is not a non-negative integer",
        ),
        (
            "{\"lswActiveLayer\":{\"layer\":-1,\"datatype\":0}}",
            "lswActiveLayer.layer is not a non-negative integer",
        ),
        (
            "{\"lswActiveLayer\":{\"layer\":1.5,\"datatype\":0}}",
            "lswActiveLayer.layer is not a non-negative integer",
        ),
        (
            "{\"lswActiveLayer\":{\"layer\":70000,\"datatype\":0}}",
            "lswActiveLayer.layer exceeds the u16 range: 70000",
        ),
        (
            "{\"lswActiveLayer\":{\"layer\":1,\"datatype\":70000}}",
            "lswActiveLayer.datatype exceeds the u16 range: 70000",
        ),
        (
            "{\"lswActiveLayer\":{\"layer\":99999999999999999999,\"datatype\":0}}",
            "lswActiveLayer.layer exceeds the u16 range: 99999999999999999999",
        ),
        ("{ broken", "invalid workspace JSON"),
    ];
    for (contents, expected) in cases {
        let root = layout_route_project(&route_layer_layout(), &route_single_schematic());
        write_workspace_session(&root, contents);
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                430,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
            )],
        );
        assert_eq!(
            error_code(&responses[0]),
            -32001,
            "{contents}: {responses:?}"
        );
        assert!(
            error_message(&responses[0]).contains(expected),
            "{contents}: expected '{expected}' in: {}",
            error_message(&responses[0])
        );
        assert!(
            error_message(&responses[0]).contains("workspace.json"),
            "{contents}: the error names the workspace file: {}",
            error_message(&responses[0])
        );
        let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
        assert_eq!(revision, 1, "{contents}: nothing routed or written");
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "{contents}");
    }
    // Atomic precedence unchanged: a malformed `routerOptions`
    // still fails first, ahead of a malformed session rung.
    let root = layout_route_project(&route_layer_layout(), &route_single_schematic());
    write_workspace_session(&root, "{\"routerOptions\":7,\"lswActiveLayer\":\"bogus\"}");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            431,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("routerOptions is not an object"),
        "routerOptions validation takes precedence: {}",
        error_message(&responses[0])
    );
    let (_, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed or written");
}

#[test]
fn layout_route_tool_listing_carries_the_patch_annotations_and_defaults() {
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":250,\"method\":\"tools/list\",\"params\":{}}".to_string()],
    );
    let tools = responses[0]
        .get("result")
        .expect("tools/list result")
        .get("tools")
        .expect("tools array")
        .as_array()
        .expect("tools array entries");
    let find = |name: &str| {
        tools
            .iter()
            .find(|tool| tool.get("name").and_then(JsonValue::as_str) == Some(name))
            .unwrap_or_else(|| panic!("tool '{name}' listed"))
            .clone()
    };
    let route = find("layout.route");
    let patch = find("layout.patch");
    // Annotations mirror `layout.patch` exactly: mutating
    // (readOnlyHint false), destructive, not idempotent, closed-world.
    let annotations = route.get("annotations").expect("route annotations");
    assert_eq!(
        annotations.get("readOnlyHint").unwrap(),
        &JsonValue::Bool(false)
    );
    assert_eq!(
        annotations.get("destructiveHint").unwrap(),
        &JsonValue::Bool(true)
    );
    assert_eq!(
        annotations.get("idempotentHint").unwrap(),
        &JsonValue::Bool(false)
    );
    assert_eq!(
        annotations.get("openWorldHint").unwrap(),
        &JsonValue::Bool(false)
    );
    let patch_annotations = patch.get("annotations").expect("patch annotations");
    for hint in [
        "readOnlyHint",
        "destructiveHint",
        "idempotentHint",
        "openWorldHint",
    ] {
        assert_eq!(annotations.get(hint), patch_annotations.get(hint), "{hint}");
    }
    // The schema requires layout and schematic and advertises the
    // CLI/GUI defaults for every routing option.
    let schema = route.get("inputSchema").expect("route inputSchema");
    let required: Vec<String> = schema
        .get("required")
        .expect("required")
        .as_array()
        .expect("required array")
        .iter()
        .map(|entry| entry.as_str().expect("required string").to_string())
        .collect();
    assert_eq!(required, ["layout", "schematic"]);
    let properties = schema.get("properties").expect("properties");
    for (key, default) in [
        ("width", 20),
        ("clearance", 20),
        ("viaCost", 50),
        ("ripup", 0),
        ("grid", 50),
    ] {
        assert_eq!(
            properties
                .get(key)
                .and_then(|property| property.get("default"))
                .and_then(JsonValue::as_i64),
            Some(default),
            "{key} default"
        );
    }
    assert_eq!(
        properties
            .get("all")
            .and_then(|property| property.get("default")),
        Some(&JsonValue::Bool(false))
    );
    // The optional `layer` selection is an optional string property
    // (not required, asserted above) describing the LAYER[/DATATYPE]
    // grammar, and the tool description names the same selection.
    let layer_property = properties.get("layer").expect("layer property");
    assert_eq!(
        layer_property.get("type").and_then(JsonValue::as_str),
        Some("string")
    );
    let layer_description = layer_property
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("layer description");
    assert!(
        layer_description.contains("LAYER") && layer_description.contains("DATATYPE"),
        "layer description names the grammar: {layer_description}"
    );
    assert!(
        layer_property.get("default").is_none(),
        "layer has no default in the schema: {layer_property:?}"
    );
    let route_description = route
        .get("description")
        .and_then(JsonValue::as_str)
        .expect("route description");
    assert!(
        route_description.contains("layer argument") && route_description.contains("stack[0]"),
        "tool description names the layer selection: {route_description}"
    );
    assert!(
        route_description.contains("lswActiveLayer"),
        "tool description names the session stack rung: {route_description}"
    );
}

// --- `layout.route` workspace `routerOptions` defaults ---------------------
//
// Option resolution is explicit argument > workspace session
// `routerOptions` (`<active>/.icstudio/workspace.json`) > built-in
// defaults. The existing tests above cover the missing-file case (no
// workspace file in their projects routes at the default width 20);
// these cover a present file.

fn write_workspace_session(root: &std::path::Path, text: &str) {
    let dir = root.join(".icstudio");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("workspace.json"), text).unwrap();
}

/// Widths of the routed path shapes appended to TOP (from index 1,
/// after the single obstacle), read back through the layout store.
fn route_top_widths(root: &std::path::Path, layout_name: &str) -> Vec<i64> {
    let (on_disk, _) = LayoutStore::open(root, layout_name).unwrap();
    route_path_segments(&on_disk.cells["TOP"].shapes[1..])
        .iter()
        .map(|(_, width)| *width)
        .collect()
}

#[test]
fn layout_route_uses_workspace_router_options_width_when_no_args() {
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    write_workspace_session(
        &root,
        "{\"schemaVersion\":1,\"routerOptions\":{\"width\":40,\"clearance\":30,\"grid\":25,\"viaCost\":7,\"maxRipupIterations\":3}}",
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            300,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["out"],
        "{reported:?}"
    );
    assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
    // The workspace width 40 reached disk (no output keys changed).
    let widths = route_top_widths(&root, "route");
    assert!(!widths.is_empty(), "route shapes committed");
    assert!(
        widths.iter().all(|width| *width == 40),
        "workspace width 40 on disk: {widths:?}"
    );
}

#[test]
fn layout_route_explicit_arg_overrides_workspace_router_options() {
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    write_workspace_session(
        &root,
        "{\"routerOptions\":{\"width\":40,\"clearance\":30,\"grid\":25,\"viaCost\":7,\"maxRipupIterations\":3}}",
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            301,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"width\":15}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["out"],
        "{reported:?}"
    );
    let widths = route_top_widths(&root, "route");
    assert!(
        widths.iter().all(|width| *width == 15),
        "explicit width 15 overrides workspace 40: {widths:?}"
    );
}

#[test]
fn layout_route_absent_or_null_workspace_router_options_use_defaults() {
    for (contents, label) in [
        ("{}", "absent routerOptions key"),
        ("{\"routerOptions\":null}", "null routerOptions"),
    ] {
        let root = layout_route_project(&route_single_layout(), &route_single_schematic());
        write_workspace_session(&root, contents);
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                302,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
            )],
        );
        let reported = structured(&responses[0]).clone();
        assert_eq!(
            route_string_array(reported.get("routed").expect("routed")),
            ["out"],
            "{label}: {reported:?}"
        );
        let widths = route_top_widths(&root, "route");
        assert!(
            widths.iter().all(|width| *width == 20),
            "{label}: built-in default width 20: {widths:?}"
        );
    }
}

#[test]
fn layout_route_workspace_router_options_without_grid_uses_grid_50() {
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    // No `grid` key: the backward-compatible workspace case loads as
    // grid 50 (the other keys are preserved).
    write_workspace_session(
        &root,
        "{\"routerOptions\":{\"width\":40,\"clearance\":20,\"viaCost\":50,\"maxRipupIterations\":0}}",
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            303,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["out"],
        "{reported:?}"
    );
    let (on_disk, _) = LayoutStore::open(&root, "route").unwrap();
    let segments = route_path_segments(&on_disk.cells["TOP"].shapes[1..]);
    assert!(
        segments.iter().all(|(_, width)| *width == 40),
        "workspace width 40 preserved: {segments:?}"
    );
    let mut points: Vec<(i64, i64)> = Vec::new();
    for (segment, _) in &segments {
        points.extend(segment.iter().copied());
    }
    assert!(
        points
            .iter()
            .all(|(x, y)| x.rem_euclid(50) == 0 && y.rem_euclid(50) == 0),
        "absent grid key routes on the 50-DBU grid: {points:?}"
    );
    assert!(
        points.contains(&(50, 50)) && points.contains(&(450, 50)),
        "both terminals snapped at grid 50: {points:?}"
    );
}

#[test]
fn layout_route_malformed_workspace_router_options_is_named_error_and_never_writes() {
    let cases: Vec<(&str, &str)> = vec![
        ("{\"routerOptions\":7}", "routerOptions is not an object"),
        (
            "{\"routerOptions\":{\"width\":\"40\",\"clearance\":20,\"grid\":50,\"viaCost\":50,\"maxRipupIterations\":0}}",
            "routerOptions.width is not a non-negative integer",
        ),
        (
            "{\"routerOptions\":{\"width\":-1,\"clearance\":20,\"grid\":50,\"viaCost\":50,\"maxRipupIterations\":0}}",
            "routerOptions.width is not a non-negative integer",
        ),
        (
            "{\"routerOptions\":{\"width\":40,\"clearance\":20,\"grid\":50,\"maxRipupIterations\":0}}",
            "routerOptions is missing viaCost",
        ),
        (
            "{\"routerOptions\":{\"width\":0,\"clearance\":20,\"grid\":50,\"viaCost\":50,\"maxRipupIterations\":0}}",
            "routerOptions.width must be positive",
        ),
        (
            "{\"routerOptions\":{\"width\":40,\"clearance\":0,\"grid\":50,\"viaCost\":50,\"maxRipupIterations\":0}}",
            "routerOptions.clearance must be positive",
        ),
        (
            "{\"routerOptions\":{\"width\":40,\"clearance\":20,\"grid\":0,\"viaCost\":50,\"maxRipupIterations\":0}}",
            "routerOptions.grid must be positive",
        ),
        (
            "{\"routerOptions\":{\"width\":40,\"clearance\":20,\"grid\":\"50\",\"viaCost\":50,\"maxRipupIterations\":0}}",
            "routerOptions.grid is not a non-negative integer",
        ),
        ("{ broken", "invalid workspace JSON"),
    ];
    for (contents, expected) in cases {
        let root = layout_route_project(&route_single_layout(), &route_single_schematic());
        write_workspace_session(&root, contents);
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                304,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
            )],
        );
        assert_eq!(
            error_code(&responses[0]),
            -32001,
            "{contents}: {responses:?}"
        );
        assert!(
            error_message(&responses[0]).contains(expected),
            "{contents}: expected '{expected}' in: {}",
            error_message(&responses[0])
        );
        assert!(
            error_message(&responses[0]).contains("workspace.json"),
            "{contents}: the error names the workspace file: {}",
            error_message(&responses[0])
        );
        let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
        assert_eq!(revision, 1, "{contents}: nothing routed or written");
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "{contents}");
    }
}

#[test]
fn layout_route_malformed_workspace_options_fail_even_when_all_args_explicit() {
    // Documented resolution (mirroring the CLI `layout route`):
    // a present `routerOptions` is validated atomically even when
    // every option is explicit — explicit arguments override the
    // stored values, not their validation.
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    write_workspace_session(&root, "{\"routerOptions\":7}");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            305,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"width\":15,\"clearance\":20,\"grid\":50,\"viaCost\":50,\"ripup\":0}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("routerOptions is not an object"),
        "{}",
        error_message(&responses[0])
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed or written");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
}

// --- `layout.route` attached-technology LEF refinement --------------------
//
// Opt-in is attachment presence: after the active-project check and
// the existing option resolution (explicit > workspace
// `routerOptions` > defaults), the workspace session's
// `attachedTechnology` is loaded once and its LEF preferred
// directions / CUT via sizes (and, in the width fixture below,
// per-layer widths/clearances) refine the derived stack. No
// attachment routes exactly as before (the tests above, unmodified).

/// Attached LEF fixture for routing: interleaved CUT layers under
/// the DEF-import numbering (metal1 `(1,0)`, via1 `(2,1)`, metal2
/// `(3,2)`, via2 `(4,3)`, metal3 `(5,4)`), anti-alternation
/// directions for a `[(1,0), (3,2), ...]` stack (alternation would
/// be Horizontal/Vertical; the LEF says Vertical/Horizontal), and a
/// `VIA12` whose CUT rect is 0.10 um square, i.e. a 100-DBU via at
/// 1000 DBU/um — distinct from every typed width used below.
/// The ROUTING layers deliberately declare no `WIDTH`/`SPACING`:
/// the per-layer width/clearance overrides are covered by
/// `ATTACHED_ROUTE_WIDTH_LEF` below, and keeping this fixture
/// width-less leaves the direction/via tests on the typed globals.
const ATTACHED_ROUTE_LEF: &str = r#"VERSION 5.8 ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.10 ;
END via1
LAYER metal2
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
END metal2
LAYER via2
  TYPE CUT ;
  WIDTH 0.10 ;
END via2
LAYER metal3
  TYPE ROUTING ;
END metal3
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.05 -0.05 0.05 0.05 ;
  LAYER metal2 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
END LIBRARY
"#;

/// The CUT-derived via size of `ATTACHED_ROUTE_LEF` in DBU.
const ATTACHED_ROUTE_VIA_SIZE_DBU: i64 = 100;

/// Stores `ATTACHED_ROUTE_LEF` as technology `routetech` (without
/// attaching it; callers record the attachment themselves).
fn store_route_technology(root: &std::path::Path) {
    TechnologyStore::save_new(root, "routetech", &parse_lef(ATTACHED_ROUTE_LEF).unwrap()).unwrap();
}

/// A two-pad `out` layout on DEF-convention pairs: pads on
/// `pad_pair` in LEAF (instance `out`), any `top_extra` shapes plus
/// one far-away dummy shape on `other_pair` in TOP, so the routing
/// stack is exactly `[pad_pair, other_pair]` (the dummy only makes
/// the pair present; it is far from every route below).
fn route_pair_layout(
    pad_pair: (u16, u16),
    other_pair: (u16, u16),
    pads: Vec<Rect>,
    top_extra: Vec<LayoutShape>,
) -> Layout {
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "LEAF".to_string(),
        shapes: pads
            .into_iter()
            .map(|rect| rect_shape(pad_pair.0, pad_pair.1, rect))
            .collect(),
        instances: Vec::new(),
    };
    let mut top_shapes = top_extra;
    top_shapes.push(rect_shape(
        other_pair.0,
        other_pair.1,
        Rect::new(2000, 2000, 2100, 2100).unwrap(),
    ));
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: top_shapes,
        instances: vec![Instance {
            name: "out".to_string(),
            cell: "LEAF".to_string(),
            origin: (0, 0),
            transform: Transform::R0,
        }],
    };
    Layout {
        name: "route".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: [("LEAF".to_string(), leaf), ("TOP".to_string(), top)]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
    }
}

/// One committed wire run: its `(layer, datatype)` pair, its path
/// points, and its width.
type CommittedWire = ((u16, u16), Vec<(i64, i64)>, i64);

/// The shapes committed to TOP from index `from`: the wire paths
/// and the square extents of via rectangles, read back through the
/// layout store.
fn route_committed(
    root: &std::path::Path,
    layout_name: &str,
    from: usize,
) -> (Vec<CommittedWire>, Vec<i64>) {
    let (on_disk, _) = LayoutStore::open(root, layout_name).unwrap();
    let mut wires = Vec::new();
    let mut via_extents = Vec::new();
    for shape in &on_disk.cells["TOP"].shapes[from..] {
        match &shape.geometry {
            Geometry::Path { points, width } => {
                wires.push(((shape.layer, shape.datatype), points.clone(), *width));
            }
            Geometry::Rectangle(rect) => {
                assert_eq!(
                    rect.max_x - rect.min_x,
                    rect.max_y - rect.min_y,
                    "via shapes are squares: {shape:?}"
                );
                via_extents.push(rect.max_x - rect.min_x);
            }
            other => panic!("unexpected committed shape geometry: {other:?}"),
        }
    }
    (wires, via_extents)
}

#[test]
fn layout_route_attached_lef_via_size_replaces_typed_width() {
    // Pads on (1,0) either side of a (1,0) wall; the straight run
    // needs a detour on (1,0) but a cheap via to (3,2) (viaCost 0
    // from the workspace `routerOptions` in the same session file
    // that records the attachment — width 40 there is the typed
    // width the LEF CUT size must replace, while its clearance 20
    // stays the via spacing; the spacing rule itself is asserted
    // on the built `ViaSpec`s in the `icstudio-mcp` unit test
    // `layout_route_attached_lef_overrides_directions_and_via_sizes`).
    let layout = route_pair_layout(
        (1, 0),
        (3, 2),
        vec![
            Rect::new(0, 0, 100, 100).unwrap(),
            Rect::new(400, 0, 500, 100).unwrap(),
        ],
        vec![rect_shape(1, 0, Rect::new(200, -100, 300, 200).unwrap())],
    );
    let root = layout_route_project(&layout, &route_single_schematic());
    store_route_technology(&root);
    write_workspace_session(
        &root,
        "{\"routerOptions\":{\"width\":40,\"clearance\":20,\"grid\":50,\"viaCost\":0,\"maxRipupIterations\":0},\"attachedTechnology\":\"routetech\"}",
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            310,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\"}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["out"],
        "{reported:?}"
    );
    assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
    assert!(
        reported.get("attached").is_none() && reported.get("technology").is_none(),
        "no provenance member is added to the output: {reported:?}"
    );
    // TOP originally held the wall plus the dummy (3,2) shape.
    let (wires, via_extents) = route_committed(&root, "route", 2);
    assert!(
        !via_extents.is_empty(),
        "the wall detour goes through a via: {wires:?}"
    );
    assert!(
        via_extents
            .iter()
            .all(|extent| *extent == ATTACHED_ROUTE_VIA_SIZE_DBU),
        "via rectangle extent is the LEF CUT size 100, not the typed \
         width 40: {via_extents:?} in {wires:?}"
    );
    assert!(
        wires.iter().all(|(_, _, width)| *width == 40),
        "the workspace typed width still draws the wires: {wires:?}"
    );
    assert!(
        wires.iter().any(|(pair, _, _)| *pair == (3, 2)),
        "the route crosses on the second stack layer: {wires:?}"
    );
}

#[test]
fn layout_route_attached_lef_directions_flip_segment_layers() {
    // Diagonal pads (50,50) -> (450,450) with viaCost 0: the
    // cheapest route splits the Manhattan run across the two stack
    // layers so each axis runs on the layer preferring it (every
    // step against a preference costs +1, and a split saves one
    // penalty per step on its axis). Legacy alternation (H on
    // (1,0), V on (3,2)) puts horizontal runs on (1,0) and vertical
    // runs on (3,2); the attached LEF (V on metal1/(1,0), H on
    // metal2/(3,2)) flips both. The split points themselves are
    // tie-broken, so only the layer-by-orientation dominance (and
    // the via size) is asserted.
    let run = |attached: bool| {
        let layout = route_pair_layout(
            (1, 0),
            (3, 2),
            vec![
                Rect::new(0, 0, 100, 100).unwrap(),
                Rect::new(400, 400, 500, 500).unwrap(),
            ],
            Vec::new(),
        );
        let root = layout_route_project(&layout, &route_single_schematic());
        if attached {
            store_route_technology(&root);
            attach_technology(&root, "routetech");
        }
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                311,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\",\"viaCost\":0}",
            )],
        );
        let reported = structured(&responses[0]).clone();
        assert_eq!(
            route_string_array(reported.get("routed").expect("routed")),
            ["out"],
            "attached={attached}: {reported:?}"
        );
        // TOP originally held only the dummy (3,2) shape.
        route_committed(&root, "route", 1)
    };
    for attached in [false, true] {
        let (wires, via_extents) = run(attached);
        let horizontal_layers: Vec<(u16, u16)> = wires
            .iter()
            .filter(|(_, points, _)| points[0].1 == points[1].1 && points[0].0 != points[1].0)
            .map(|(pair, _, _)| *pair)
            .collect();
        let vertical_layers: Vec<(u16, u16)> = wires
            .iter()
            .filter(|(_, points, _)| points[0].0 == points[1].0 && points[0].1 != points[1].1)
            .map(|(pair, _, _)| *pair)
            .collect();
        assert!(
            !horizontal_layers.is_empty() && !vertical_layers.is_empty(),
            "attached={attached}: both axes are routed: {wires:?}"
        );
        let (expected_horizontal, expected_vertical) = if attached {
            ((3, 2), (1, 0))
        } else {
            ((1, 0), (3, 2))
        };
        assert!(
            horizontal_layers
                .iter()
                .all(|pair| *pair == expected_horizontal),
            "attached={attached}: every horizontal run on {expected_horizontal:?}: {wires:?}"
        );
        assert!(
            vertical_layers
                .iter()
                .all(|pair| *pair == expected_vertical),
            "attached={attached}: every vertical run on {expected_vertical:?}: {wires:?}"
        );
        assert!(
            !via_extents.is_empty()
                && via_extents.iter().all(|extent| {
                    *extent
                        == if attached {
                            ATTACHED_ROUTE_VIA_SIZE_DBU
                        } else {
                            20
                        }
                }),
            "attached={attached}: via extents follow the LEF CUT size \
             only when attached (else the typed width 20): {via_extents:?}"
        );
    }
}

#[test]
fn layout_route_attached_lef_foreign_pairs_route_identically() {
    // Foreign pairs (68,20)/(69,20) map to no included LEF layer,
    // so every override is `None` and the attached run must be
    // identical to the unattached run — summary and stored layout.
    let run = |attached: bool| {
        let layout = route_pair_layout(
            (68, 20),
            (69, 20),
            vec![
                Rect::new(0, 0, 100, 100).unwrap(),
                Rect::new(400, 0, 500, 100).unwrap(),
            ],
            vec![rect_shape(68, 20, Rect::new(200, -100, 300, 200).unwrap())],
        );
        let root = layout_route_project(&layout, &route_single_schematic());
        if attached {
            store_route_technology(&root);
            attach_technology(&root, "routetech");
        }
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                312,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"68/20\",\"viaCost\":0}",
            )],
        );
        let reported = structured(&responses[0]).clone();
        let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
        (reported, on_disk, revision)
    };
    let (legacy_summary, legacy_layout, legacy_revision) = run(false);
    let (attached_summary, attached_layout, attached_revision) = run(true);
    assert_eq!(legacy_revision, 2, "the foreign route commits one revision");
    assert_eq!(attached_summary, legacy_summary);
    assert_eq!(attached_layout, legacy_layout);
    assert_eq!(attached_revision, legacy_revision);
    assert!(
        attached_layout.cells["TOP"]
            .shapes
            .iter()
            .any(|shape| shape.layer == 69),
        "the (identical) route really uses the second foreign layer: {:?}",
        attached_layout.cells["TOP"].shapes
    );
}

#[test]
fn layout_route_attached_but_deleted_and_malformed_attachment_route_nothing() {
    // Attached-but-deleted: the store's named error, `-32001`,
    // revision unchanged (the `layout.import` DEF precedent).
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    attach_technology(&root, "ghost");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            313,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(error_message(&responses[0]), "unknown technology 'ghost'");
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed for a deleted attachment");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");

    // Present-but-malformed `attachedTechnology`: the shared
    // extraction's named `-32001` wordings, nothing routed. The
    // non-JSON / non-object shapes fail in the earlier
    // `routerOptions` resolution with the same wordings.
    for (index, (contents, expected)) in [
        (
            "{\"attachedTechnology\":7}",
            "attachedTechnology is not a string",
        ),
        ("{ broken", "invalid workspace JSON"),
        ("[1, 2]", "workspace is not an object"),
    ]
    .iter()
    .enumerate()
    {
        let root = layout_route_project(&route_single_layout(), &route_single_schematic());
        write_workspace_session(&root, contents);
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                314 + index as u64,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
            )],
        );
        assert_eq!(
            error_code(&responses[0]),
            -32001,
            "case {index}: {responses:?}"
        );
        assert!(
            error_message(&responses[0]).contains(expected),
            "case {index}: expected '{expected}' in: {}",
            error_message(&responses[0])
        );
        let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
        assert_eq!(revision, 1, "case {index}: nothing routed or written");
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "case {index}");
    }

    // Ordering: the attachment loads only after option resolution,
    // so a malformed `routerOptions` still fails first even when
    // the attachment is also deleted.
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    write_workspace_session(
        &root,
        "{\"routerOptions\":7,\"attachedTechnology\":\"ghost\"}",
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            317,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("routerOptions is not an object"),
        "routerOptions validation takes precedence: {}",
        error_message(&responses[0])
    );
    let (_, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed or written");
}

#[test]
fn layout_route_attached_lef_batch_uses_lef_via_size() {
    // Batch spot-check: the library loaded once for the call
    // refines every net's routing, so the batch's via rectangles
    // carry the LEF CUT-derived size.
    let mut layout = route_all_layout();
    layout
        .cells
        .get_mut("TOP")
        .expect("top cell")
        .shapes
        .push(rect_shape(3, 2, Rect::new(2000, 2000, 2100, 2100).unwrap()));
    let root = layout_route_project(&layout, &route_all_schematic());
    store_route_technology(&root);
    attach_technology(&root, "routetech");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            318,
            "layout.route",
            "{\"layout\":\"routeall\",\"schematic\":\"routeall\",\"all\":true,\"viaCost\":0,\"layer\":\"1/0\"}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["aaa", "bbb"],
        "{reported:?}"
    );
    assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
    // TOP originally held the four walls plus the (3,2) dummy.
    let (wires, via_extents) = route_committed(&root, "routeall", 5);
    assert!(
        !via_extents.is_empty(),
        "the batch routes through vias: {wires:?}"
    );
    assert!(
        via_extents
            .iter()
            .all(|extent| *extent == ATTACHED_ROUTE_VIA_SIZE_DBU),
        "batch via rectangles carry the LEF CUT size 100: {via_extents:?}"
    );
}

/// Attached LEF fixture with differing per-layer `WIDTH`/`SPACING`:
/// metal1 `(1,0)` is 0.04/0.01 um and metal2 `(3,2)` is 0.08/0.02 um,
/// i.e. widths 40/80 DBU and clearances 10/20 DBU at the layouts'
/// 1000 DBU/um — distinct from each other and from the typed
/// defaults (20/20) and the 100-DBU CUT via. Directions match
/// `ATTACHED_ROUTE_LEF` (Vertical/Horizontal) so the diagonal
/// fixture below splits across both stack layers.
const ATTACHED_ROUTE_WIDTH_LEF: &str = r#"VERSION 5.8 ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  WIDTH 0.04 ;
  SPACING 0.01 ;
END metal1
LAYER via1
  TYPE CUT ;
  WIDTH 0.10 ;
END via1
LAYER metal2
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  WIDTH 0.08 ;
  SPACING 0.02 ;
END metal2
LAYER via2
  TYPE CUT ;
  WIDTH 0.10 ;
END via2
LAYER metal3
  TYPE ROUTING ;
END metal3
VIA VIA12
  LAYER metal1 ;
  RECT -0.10 -0.10 0.10 0.10 ;
  LAYER via1 ;
  RECT -0.05 -0.05 0.05 0.05 ;
  LAYER metal2 ;
  RECT -0.10 -0.10 0.10 0.10 ;
END VIA12
END LIBRARY
"#;

#[test]
fn layout_route_attached_lef_per_layer_widths_emitted_and_via_unchanged() {
    // Diagonal pads with viaCost 0: the route splits across the two
    // stack layers by the LEF directions (as in the directions
    // test), so the emitted wires name their layer's LEF WIDTH —
    // 40 on (1,0), 80 on (3,2) — while every via rectangle keeps
    // the 100-DBU CUT size. Without an attachment every wire keeps
    // the typed default width 20.
    let run = |attached: bool| {
        let layout = route_pair_layout(
            (1, 0),
            (3, 2),
            vec![
                Rect::new(0, 0, 100, 100).unwrap(),
                Rect::new(400, 400, 500, 500).unwrap(),
            ],
            Vec::new(),
        );
        let root = layout_route_project(&layout, &route_single_schematic());
        if attached {
            TechnologyStore::save_new(
                &root,
                "routewidthtech",
                &parse_lef(ATTACHED_ROUTE_WIDTH_LEF).unwrap(),
            )
            .unwrap();
            attach_technology(&root, "routewidthtech");
        }
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                910,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\",\"viaCost\":0}",
            )],
        );
        let reported = structured(&responses[0]).clone();
        assert_eq!(
            route_string_array(reported.get("routed").expect("routed")),
            ["out"],
            "attached={attached}: {reported:?}"
        );
        assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
        assert!(
            reported.get("attached").is_none() && reported.get("technology").is_none(),
            "no provenance member is added to the output: {reported:?}"
        );
        // TOP originally held only the dummy (3,2) shape.
        route_committed(&root, "route", 1)
    };
    let (wires, via_extents) = run(true);
    assert!(
        wires.iter().any(|(pair, _, _)| *pair == (1, 0))
            && wires.iter().any(|(pair, _, _)| *pair == (3, 2)),
        "the attached route emits wires on both stack layers: {wires:?}"
    );
    for (pair, _, width) in &wires {
        let expected = if *pair == (1, 0) { 40 } else { 80 };
        assert_eq!(
            *width, expected,
            "wire on {pair:?} carries its LEF WIDTH ({expected} DBU): {wires:?}"
        );
    }
    assert!(
        !via_extents.is_empty()
            && via_extents
                .iter()
                .all(|extent| *extent == ATTACHED_ROUTE_VIA_SIZE_DBU),
        "via rectangles keep the CUT size 100, not a per-layer width: {via_extents:?}"
    );
    let (wires, via_extents) = run(false);
    assert!(
        wires.iter().all(|(_, _, width)| *width == 20),
        "absent attachment keeps the typed default width 20 on every wire: {wires:?}"
    );
    assert!(
        !via_extents.is_empty() && via_extents.iter().all(|extent| *extent == 20),
        "absent attachment keeps the synthesized via size (typed width 20): {via_extents:?}"
    );
}

#[test]
fn layout_route_attached_non_integer_dbu_is_named_error_and_absent_routes() {
    // A layout at 3e-9 m/DBU has no exact integer DBU-per-micron
    // (1e-6 / 3e-9 = 333.33...). With an attached technology that
    // derivation is the named `-32001` and nothing is routed; with
    // no attachment it is never derived and the same layout routes.
    let bad_dbu_layout = || {
        let mut layout = route_pair_layout(
            (1, 0),
            (3, 2),
            vec![
                Rect::new(0, 0, 100, 100).unwrap(),
                Rect::new(400, 400, 500, 500).unwrap(),
            ],
            Vec::new(),
        );
        layout.dbu_in_meters = 3e-9;
        layout
    };
    let root = layout_route_project(&bad_dbu_layout(), &route_single_schematic());
    store_route_technology(&root);
    attach_technology(&root, "routetech");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            911,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\",\"viaCost\":0}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    let message = error_message(&responses[0]);
    assert!(
        message.contains("cannot derive dbu_per_micron for layout 'route'"),
        "the named DBU derivation error surfaces verbatim: {message}"
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed for a non-integer attached DBU");
    assert_eq!(
        on_disk.cells["TOP"].shapes.len(),
        1,
        "only the dummy shape: nothing was committed"
    );

    let root = layout_route_project(&bad_dbu_layout(), &route_single_schematic());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            912,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\",\"viaCost\":0}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["out"],
        "absent attachment routes the non-integer-DBU layout: {reported:?}"
    );
    assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
}

// --- `layout.route` attached canonical-technology refinement -----------
//
// Canonical-only attachment: a `<effective-name>.ictech` sibling
// (PdkCodec text) in the technology store, consulted only when no
// `<effective-name>.lef` is stored under the effective name. It
// refines directions/widths/clearances with via sizes synthesized
// (no CUT geometry in the canonical type); a stored LEF always
// wins (the sibling is not read); a corrupt sibling (when
// consulted) is a named `-32001` with no fallback; neither file
// stored keeps the `unknown technology '<name>'` shape. MCP-local
// mirror of the CLI canonical route fixtures/assertions.

/// LEF fixture matching the canonical technology below (the CLI
/// `route_widths_lef` mirror): metal1 `(1,0)` HORIZONTAL
/// WIDTH/SPACING 0.30/0.05 um, CUT via1, metal2 `(3,2)` VERTICAL
/// 0.20/0.08 um, and a VIA12 whose CUT rect is 0.08 um square,
/// i.e. an 80-DBU via at 1000 DBU/um.
const ROUTE_CANONICAL_WIDTH_LEF: &str = r#"VERSION 5.8 ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
LAYER metal1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  WIDTH 0.30 ;
  SPACING 0.05 ;
END metal1
LAYER via1
  TYPE CUT ;
END via1
LAYER metal2
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  WIDTH 0.20 ;
  SPACING 0.08 ;
END metal2
VIA VIA12
  LAYER metal1 ;
  RECT -0.04 -0.04 0.04 0.04 ;
  LAYER via1 ;
  RECT -0.04 -0.03 0.04 0.03 ;
  LAYER metal2 ;
  RECT -0.04 -0.04 0.04 0.04 ;
END VIA12
END LIBRARY
"#;

/// The 80-DBU CUT-derived via size of `ROUTE_CANONICAL_WIDTH_LEF`.
const ROUTE_CANONICAL_LEF_VIA_SIZE_DBU: i64 = 80;

/// Hand-built canonical technology for the canonical-only route
/// tests: the `ROUTE_CANONICAL_WIDTH_LEF` layering and values
/// (metal1 `(1, 0)` HORIZONTAL 0.30/0.05 um, CUT `(2, 1)`,
/// metal2 `(3, 2)` VERTICAL 0.20/0.08 um) as a canonical
/// `icstudio_pdk::Technology`, with pitches present to prove
/// they are ignored en route.
fn route_canonical_technology() -> icstudio_pdk::Technology {
    let mut technology =
        icstudio_pdk::Technology::create("routetech", 1000).expect("create technology");
    technology
        .add_layer(
            icstudio_pdk::Layer::new("metal1", "drawing", 1, 0).with_routing_attributes(
                Some("HORIZONTAL".to_string()),
                Some(0.30),
                Some(0.05),
                Some(0.60),
            ),
        )
        .expect("add metal1");
    technology
        .add_layer(
            icstudio_pdk::Layer::new("via1", "cut", 2, 1).with_routing_attributes(
                None,
                Some(0.20),
                Some(0.20),
                None,
            ),
        )
        .expect("add via1");
    technology
        .add_layer(
            icstudio_pdk::Layer::new("metal2", "drawing", 3, 2).with_routing_attributes(
                Some("VERTICAL".to_string()),
                Some(0.20),
                Some(0.08),
                Some(0.40),
            ),
        )
        .expect("add metal2");
    technology
}

/// Writes `technology` as the canonical sibling
/// `<root>/.icstudio/technology/<name>.ictech` (PdkCodec text).
fn write_canonical_route_technology(
    root: &std::path::Path,
    name: &str,
    technology: &icstudio_pdk::Technology,
) {
    let directory = TechnologyStore::root(root);
    std::fs::create_dir_all(&directory).unwrap();
    let text = icstudio_pdk::PdkCodec::serialize(technology).expect("serialize canonical");
    std::fs::write(directory.join(format!("{name}.ictech")), text).unwrap();
}

/// Layout for the canonical width tests (the CLI
/// `route_widths_layout` mirror, scaled so the 300-DBU metal1
/// width / 50 clearance margin cannot block a terminal): pads on
/// `(1,0)` under the instance named `out` (centres (250, 250) and
/// (2250, 250)), a tall wall on `(1,0)` spanning x 1000..1500
/// between them, and one far-away shape on `(3,2)` so that pair
/// enters the stack. TOP holds exactly those two shapes, so the
/// committed route starts at index 2.
fn route_canonical_widths_layout() -> Layout {
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "LEAF".to_string(),
        shapes: vec![
            rect_shape(1, 0, Rect::new(0, 0, 500, 500).unwrap()),
            rect_shape(1, 0, Rect::new(2000, 0, 2500, 500).unwrap()),
        ],
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: vec![
            rect_shape(1, 0, Rect::new(1000, -5000, 1500, 5000).unwrap()),
            rect_shape(3, 2, Rect::new(10000, 10000, 10500, 10500).unwrap()),
        ],
        instances: vec![Instance {
            name: "out".to_string(),
            cell: "LEAF".to_string(),
            origin: (0, 0),
            transform: Transform::R0,
        }],
    };
    Layout {
        name: "route".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: [("LEAF".to_string(), leaf), ("TOP".to_string(), top)]
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
    }
}

#[test]
fn layout_route_canonical_only_attachment_reaches_committed_tracks() {
    // Canonical-only fixture: workspace `attachedTechnology` names
    // `routetech`, and only `<routetech>.ictech` is stored -- no
    // LEF file. Committed (1,0) tracks carry the canonical width
    // 300 (0.30 um at 1000 DBU/um) and (3,2) tracks 200, while via
    // rectangles keep the SYNTHESIZED typed width 20 (canonical
    // technology has no CUT geometry -- the LEF path would emit 80).
    let root = layout_route_project(&route_canonical_widths_layout(), &route_single_schematic());
    write_canonical_route_technology(&root, "routetech", &route_canonical_technology());
    attach_technology(&root, "routetech");
    assert!(
        !TechnologyStore::path(&root, "routetech").unwrap().exists(),
        "fixture is canonical-only: no LEF stored"
    );
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            913,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"viaCost\":5}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["out"],
        "{reported:?}"
    );
    assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
    assert!(
        reported.get("attached").is_none() && reported.get("technology").is_none(),
        "no provenance member is added to the output: {reported:?}"
    );
    // TOP originally held the wall plus the far-away (3,2) dummy.
    let (wires, via_extents) = route_committed(&root, "route", 2);
    let widths_on = |layer: u16| {
        wires
            .iter()
            .filter(|(pair, _, _)| pair.0 == layer)
            .map(|(_, _, width)| *width)
            .collect::<Vec<_>>()
    };
    let metal1_widths = widths_on(1);
    let metal2_widths = widths_on(3);
    assert!(
        !metal1_widths.is_empty() && metal1_widths.iter().all(|width| *width == 300),
        "(1,0) tracks carry canonical width_um 0.30um = 300 DBU, not typed 20: {metal1_widths:?} in {wires:?}"
    );
    assert!(
        !metal2_widths.is_empty() && metal2_widths.iter().all(|width| *width == 200),
        "(3,2) tracks carry canonical width_um 0.20um = 200 DBU, not typed 20: {metal2_widths:?} in {wires:?}"
    );
    assert!(
        !via_extents.is_empty() && via_extents.iter().all(|extent| *extent == 20),
        "via rectangles keep the synthesized typed width 20 (canonical has no CUT geometry): {via_extents:?} in {wires:?}"
    );
}

#[test]
fn layout_route_lef_attachment_wins_over_canonical_sibling() {
    // Both files stored under the effective name: the LEF rung
    // applies byte-identically (widths 300/200, CUT-derived via
    // 80) and the canonical sibling (widths 0.99/0.88 um) is not
    // consulted for the refinement.
    let root = layout_route_project(&route_canonical_widths_layout(), &route_single_schematic());
    TechnologyStore::save_new(
        &root,
        "routetech",
        &parse_lef(ROUTE_CANONICAL_WIDTH_LEF).unwrap(),
    )
    .unwrap();
    let mut differing =
        icstudio_pdk::Technology::create("routetech", 1000).expect("create technology");
    differing
        .add_layer(
            icstudio_pdk::Layer::new("metal1", "drawing", 1, 0).with_routing_attributes(
                Some("VERTICAL".to_string()),
                Some(0.99),
                Some(0.05),
                None,
            ),
        )
        .expect("add metal1");
    differing
        .add_layer(
            icstudio_pdk::Layer::new("metal2", "drawing", 3, 2).with_routing_attributes(
                Some("HORIZONTAL".to_string()),
                Some(0.88),
                Some(0.08),
                None,
            ),
        )
        .expect("add metal2");
    write_canonical_route_technology(&root, "routetech", &differing);
    attach_technology(&root, "routetech");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            914,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"viaCost\":5}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["out"],
        "{reported:?}"
    );
    assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
    // TOP originally held the wall plus the far-away (3,2) dummy.
    let (wires, via_extents) = route_committed(&root, "route", 2);
    let widths_on = |layer: u16| {
        wires
            .iter()
            .filter(|(pair, _, _)| pair.0 == layer)
            .map(|(_, _, width)| *width)
            .collect::<Vec<_>>()
    };
    assert!(
        !widths_on(1).is_empty() && widths_on(1).iter().all(|width| *width == 300),
        "(1,0) tracks carry LEF WIDTH 300, not canonical 990: {:?}",
        widths_on(1)
    );
    assert!(
        !widths_on(3).is_empty() && widths_on(3).iter().all(|width| *width == 200),
        "(3,2) tracks carry LEF WIDTH 200, not canonical 880: {:?}",
        widths_on(3)
    );
    assert!(
        !via_extents.is_empty()
            && via_extents
                .iter()
                .all(|extent| *extent == ROUTE_CANONICAL_LEF_VIA_SIZE_DBU),
        "via rectangles keep the LEF CUT-derived 80x80: {via_extents:?} in {wires:?}"
    );
}

#[test]
fn layout_route_corrupt_canonical_sibling_is_named_error() {
    // Corrupt `.ictech` (no LEF stored, so the canonical rung is
    // consulted): the PDK decode wording surfaces verbatim as a
    // `-32001`, nothing is routed, and there is no fallback to
    // the legacy synthesized stack.
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    let directory = TechnologyStore::root(&root);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(
        directory.join("routetech.ictech"),
        "not a canonical technology\n",
    )
    .unwrap();
    attach_technology(&root, "routetech");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            915,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    let message = error_message(&responses[0]);
    assert!(
        message.contains("unsupported PDK header"),
        "corrupt canonical wording verbatim: {message}"
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(
        revision, 1,
        "nothing routed for a corrupt canonical sibling"
    );
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
}

#[test]
fn layout_route_missing_both_technologies_is_unknown_technology() {
    // Neither `<name>.lef` nor `<name>.ictech` stored under the
    // effective name: the store's named unknown-technology error,
    // byte-identical to the LEF-only load, nothing routed.
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    attach_technology(&root, "ghosttech");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            916,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(
        error_message(&responses[0]),
        "unknown technology 'ghosttech'"
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed when neither file is stored");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");
}

// --- Per-layout technology sidecar: precedence, corrupt/deleted
// rungs, and the `layout.attachTechnology`/`detachTechnology` tools --

/// Stores `lef_text` as technology `name` in `root`.
fn store_named_technology(root: &std::path::Path, name: &str, lef_text: &str) {
    TechnologyStore::save_new(root, name, &parse_lef(lef_text).unwrap()).unwrap();
}

#[test]
fn layout_route_per_layout_sidecar_beats_workspace_attachment() {
    // `routetech` (sidecar A) has the 100-DBU CUT via of
    // `ATTACHED_ROUTE_LEF`; `bigtech` (workspace B) differs only in
    // the VIA12 CUT rect (0.30 um = 300 DBU), so the committed via
    // extents name the rung that supplied the library.
    let big_lef =
        ATTACHED_ROUTE_LEF.replace("RECT -0.05 -0.05 0.05 0.05", "RECT -0.15 -0.15 0.15 0.15");
    assert_ne!(big_lef, ATTACHED_ROUTE_LEF);
    let run = |workspace: Option<&str>, sidecar: Option<&str>| {
        let layout = route_pair_layout(
            (1, 0),
            (3, 2),
            vec![
                Rect::new(0, 0, 100, 100).unwrap(),
                Rect::new(400, 0, 500, 100).unwrap(),
            ],
            vec![rect_shape(1, 0, Rect::new(200, -100, 300, 200).unwrap())],
        );
        let root = layout_route_project(&layout, &route_single_schematic());
        store_named_technology(&root, "routetech", ATTACHED_ROUTE_LEF);
        store_named_technology(&root, "bigtech", &big_lef);
        if let Some(name) = workspace {
            attach_technology(&root, name);
        }
        if let Some(name) = sidecar {
            LayoutStore::set_technology(&root, "route", Some(name)).unwrap();
        }
        let server = McpServer::new(root.clone(), Some(root.clone()));
        let responses = serve(
            &server,
            &[tool_call(
                320,
                "layout.route",
                "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\",\"viaCost\":0,\"width\":40}",
            )],
        );
        let reported = structured(&responses[0]).clone();
        assert_eq!(
            route_string_array(reported.get("routed").expect("routed")),
            ["out"],
            "workspace={workspace:?} sidecar={sidecar:?}: {reported:?}"
        );
        assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
        assert!(
            reported.get("attached").is_none() && reported.get("technology").is_none(),
            "no provenance member is added to the output: {reported:?}"
        );
        // TOP originally held the wall plus the dummy (3,2) shape.
        let (_, via_extents) = route_committed(&root, "route", 2);
        assert!(
            !via_extents.is_empty(),
            "workspace={workspace:?} sidecar={sidecar:?}: the wall detour goes through a via"
        );
        via_extents
    };
    // Sidecar (100) beats a valid workspace attachment (300).
    let extents = run(Some("bigtech"), Some("routetech"));
    assert!(
        extents
            .iter()
            .all(|extent| *extent == ATTACHED_ROUTE_VIA_SIZE_DBU),
        "sidecar A wins over workspace B: via extents are A's 100, not B's 300: {extents:?}"
    );
    // Workspace rung alone still applies (proves the B fixture differs).
    let extents = run(Some("bigtech"), None);
    assert!(
        extents.iter().all(|extent| *extent == 300),
        "workspace B alone gives the 300-DBU CUT size: {extents:?}"
    );
    // Sidecar alone (no workspace attachment) refines routing.
    let extents = run(None, Some("routetech"));
    assert!(
        extents
            .iter()
            .all(|extent| *extent == ATTACHED_ROUTE_VIA_SIZE_DBU),
        "sidecar-only refinement gives the 100-DBU CUT size: {extents:?}"
    );
    // Neither rung: the typed width (40) is the synthesized via size.
    let extents = run(None, None);
    assert!(
        extents.iter().all(|extent| *extent == 40),
        "no effective technology gives the typed-width via size 40: {extents:?}"
    );
}

#[test]
fn layout_route_corrupt_or_deleted_sidecar_never_falls_back() {
    // Corrupt sidecar with a VALID workspace attachment: the sidecar
    // error is reported verbatim (-32001) and nothing is routed --
    // the workspace rung is never consulted as a fallback.
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    store_route_technology(&root);
    attach_technology(&root, "routetech");
    let tech_path = LayoutStore::technology_path(&root, "route").unwrap();
    std::fs::write(&tech_path, "bad tech name!").unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            321,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    let message = error_message(&responses[0]);
    assert!(
        message.contains("layout 'route' technology file")
            && message.contains("is not a valid technology name"),
        "corrupt sidecar wording verbatim: {message}"
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed for a corrupt sidecar");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 1, "only the obstacle");

    // Sidecar naming a deleted technology, again with a valid
    // workspace attachment: the store's `unknown technology` for the
    // SIDECAR name surfaces verbatim, still with no fallback.
    let root = layout_route_project(&route_single_layout(), &route_single_schematic());
    store_route_technology(&root);
    attach_technology(&root, "routetech");
    LayoutStore::set_technology(&root, "route", Some("ghosttech")).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            322,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(
        error_message(&responses[0]),
        "unknown technology 'ghosttech'"
    );
    let (_, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed for a deleted-ref sidecar");
}

#[test]
fn layout_attach_detach_technology_round_trip_and_validation() {
    let root = chip_project();
    store_named_technology(&root, "demo", ATTACHED_ROUTE_LEF);
    store_named_technology(&root, "other", ATTACHED_ROUTE_LEF);
    let server = McpServer::new(root.clone(), Some(root.clone()));

    // Unknown layout: named -32001, and no sidecar is written.
    let responses = serve(
        &server,
        &[tool_call(
            330,
            "layout.attachTechnology",
            "{\"layout\":\"ghost\",\"name\":\"demo\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("unknown layout 'ghost'"),
        "{}",
        error_message(&responses[0])
    );
    assert_eq!(LayoutStore::technology(&root, "chip").unwrap(), None);

    // Unknown technology: the store's named error, sidecar untouched.
    let responses = serve(
        &server,
        &[tool_call(
            331,
            "layout.attachTechnology",
            "{\"layout\":\"chip\",\"name\":\"ghosttech\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(
        error_message(&responses[0]),
        "unknown technology 'ghosttech'"
    );
    assert_eq!(LayoutStore::technology(&root, "chip").unwrap(), None);

    // Successful attach: exact {layout, technology} output, sidecar
    // recorded, and no revision bump.
    let responses = serve(
        &server,
        &[tool_call(
            332,
            "layout.attachTechnology",
            "{\"layout\":\"chip\",\"name\":\"demo\"}",
        )],
    );
    let attached = structured(&responses[0]).clone();
    assert_eq!(attached.get("layout").unwrap().as_str(), Some("chip"));
    assert_eq!(attached.get("technology").unwrap().as_str(), Some("demo"));
    assert_eq!(
        LayoutStore::technology(&root, "chip").unwrap(),
        Some("demo".to_string())
    );
    let (_, revision) = LayoutStore::open(&root, "chip").unwrap();
    assert_eq!(revision, 1, "attaching writes no layout revision");

    // Re-attaching replaces the sidecar.
    let responses = serve(
        &server,
        &[tool_call(
            333,
            "layout.attachTechnology",
            "{\"layout\":\"chip\",\"name\":\"other\"}",
        )],
    );
    assert_eq!(
        structured(&responses[0])
            .get("technology")
            .unwrap()
            .as_str(),
        Some("other")
    );
    assert_eq!(
        LayoutStore::technology(&root, "chip").unwrap(),
        Some("other".to_string())
    );

    // A failed attach (unknown technology) leaves the recorded
    // sidecar untouched.
    let responses = serve(
        &server,
        &[tool_call(
            334,
            "layout.attachTechnology",
            "{\"layout\":\"chip\",\"name\":\"ghosttech\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(
        LayoutStore::technology(&root, "chip").unwrap(),
        Some("other".to_string()),
        "failed attach must not touch the existing sidecar"
    );

    // Detach clears the sidecar and reports technology null.
    let responses = serve(
        &server,
        &[tool_call(
            335,
            "layout.detachTechnology",
            "{\"layout\":\"chip\"}",
        )],
    );
    let detached = structured(&responses[0]).clone();
    assert_eq!(detached.get("layout").unwrap().as_str(), Some("chip"));
    assert_eq!(detached.get("technology"), Some(&JsonValue::Null));
    assert_eq!(LayoutStore::technology(&root, "chip").unwrap(), None);

    // Detach is idempotent for an absent sidecar.
    let responses = serve(
        &server,
        &[tool_call(
            336,
            "layout.detachTechnology",
            "{\"layout\":\"chip\"}",
        )],
    );
    assert_eq!(structured(&responses[0]), &detached, "{responses:?}");
    assert_eq!(LayoutStore::technology(&root, "chip").unwrap(), None);

    // Detach of an unknown layout is still an error.
    let responses = serve(
        &server,
        &[tool_call(
            337,
            "layout.detachTechnology",
            "{\"layout\":\"ghost\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert!(
        error_message(&responses[0]).contains("unknown layout 'ghost'"),
        "{}",
        error_message(&responses[0])
    );
}

#[test]
fn layout_attach_detach_bad_args_name_fields_before_active_project() {
    // No active project: bad arguments still report -32602 naming the
    // field, before the -32003 active-project requirement.
    let server = McpServer::new(unique_temp(), None);
    let cases: [(u64, &str, &str, &str); 6] = [
        (340, "layout.attachTechnology", "{}", "'layout'"),
        (
            341,
            "layout.attachTechnology",
            "{\"layout\":\"chip\"}",
            "'name'",
        ),
        (
            342,
            "layout.attachTechnology",
            "{\"layout\":42,\"name\":\"demo\"}",
            "'layout'",
        ),
        (
            343,
            "layout.attachTechnology",
            "{\"layout\":\"chip\",\"name\":42}",
            "'name'",
        ),
        (344, "layout.detachTechnology", "{}", "'layout'"),
        (
            345,
            "layout.detachTechnology",
            "{\"layout\":42}",
            "'layout'",
        ),
    ];
    for (id, tool, arguments, field) in cases {
        let responses = serve(&server, &[tool_call(id, tool, arguments)]);
        assert_eq!(
            error_code(&responses[0]),
            -32602,
            "{tool} {arguments}: {responses:?}"
        );
        assert!(
            error_message(&responses[0]).contains(field),
            "{tool} {arguments}: {}",
            error_message(&responses[0])
        );
    }
    // Valid arguments without an active project: -32003.
    for (id, tool, arguments) in [
        (
            346,
            "layout.attachTechnology",
            "{\"layout\":\"chip\",\"name\":\"demo\"}",
        ),
        (347, "layout.detachTechnology", "{\"layout\":\"chip\"}"),
    ] {
        let responses = serve(&server, &[tool_call(id, tool, arguments)]);
        assert_eq!(error_code(&responses[0]), -32003, "{tool}: {responses:?}");
    }
}

#[test]
fn layout_attach_detach_tools_advertise_attach_annotations() {
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &["{\"jsonrpc\":\"2.0\",\"id\":350,\"method\":\"tools/list\",\"params\":{}}".to_string()],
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
    // Both tools mirror `technology.attach`'s annotation tuple
    // exactly (mutating, not destructive, not idempotent,
    // closed-world) and so join the parity mutating inventory.
    let attach = find("layout.attachTechnology");
    let detach = find("layout.detachTechnology");
    let technology_attach = find("technology.attach");
    assert_eq!(
        attach.get("annotations").unwrap(),
        technology_attach.get("annotations").unwrap()
    );
    assert_eq!(
        detach.get("annotations").unwrap(),
        technology_attach.get("annotations").unwrap()
    );
    assert_eq!(required(attach), ["layout", "name"]);
    assert_eq!(required(detach), ["layout"]);
    let attach_description = attach
        .get("description")
        .and_then(|value| value.as_str())
        .expect("attachTechnology description");
    for needle in [
        "per-layout",
        "sidecar",
        "workspace-attached",
        "explicit lef import never sets it",
    ] {
        assert!(attach_description.contains(needle), "{attach_description}");
    }
    let detach_description = detach
        .get("description")
        .and_then(|value| value.as_str())
        .expect("detachTechnology description");
    for needle in ["per-layout", "sidecar", "workspace-attached", "Idempotent"] {
        assert!(detach_description.contains(needle), "{detach_description}");
    }
}

// --- `layout.route` per-library rung of the effective technology ---
//
// The shared resolver inserts the per-library registry rung
// (view-links reverse lookup) between the per-layout sidecar and
// the workspace attachment. The wall-detour fixture below makes
// the supplying rung observable through the committed via sizes:
// `routetech` (the library fixture) carries a 100-DBU CUT via,
// `midtech` 200 DBU and `bigtech` 300 DBU, against a typed width
// of 40. A missing project snapshot (`project.icst` absent) must
// skip the library rung silently rather than fail the route,
// while a present-but-malformed snapshot is a named `-32001`.

/// The wall-detour layout of the sidecar precedence test: pads on
/// `(1, 0)` either side of a `(1, 0)` wall, so the `viaCost:0`
/// route detours through a via to `(3, 2)`.
fn library_rung_wall_layout() -> Layout {
    route_pair_layout(
        (1, 0),
        (3, 2),
        vec![
            Rect::new(0, 0, 100, 100).unwrap(),
            Rect::new(400, 0, 500, 100).unwrap(),
        ],
        vec![rect_shape(1, 0, Rect::new(200, -100, 300, 200).unwrap())],
    )
}

/// Stores the three via-size technologies (`routetech` 100 DBU,
/// `midtech` 200 DBU, `bigtech` 300 DBU CUT) distinguished only by
/// the `VIA12` CUT rect, mirroring the sidecar fixture's derivation.
fn store_library_rung_technologies(root: &std::path::Path) {
    store_named_technology(root, "routetech", ATTACHED_ROUTE_LEF);
    store_named_technology(
        root,
        "midtech",
        &ATTACHED_ROUTE_LEF.replace("RECT -0.05 -0.05 0.05 0.05", "RECT -0.10 -0.10 0.10 0.10"),
    );
    store_named_technology(
        root,
        "bigtech",
        &ATTACHED_ROUTE_LEF.replace("RECT -0.05 -0.05 0.05 0.05", "RECT -0.15 -0.15 0.15 0.15"),
    );
}

/// A route project whose snapshot carries `libraries` (each with
/// cell `inv` and a `layout` view linked to the layout artifact),
/// with `assignments` saved in the library-technology registry.
/// An assignment may name a library absent from the snapshot.
fn linked_route_project(
    layout: &Layout,
    schematic: &icstudio_schematic::Schematic,
    libraries: &[&str],
    assignments: &[(&str, &str)],
) -> PathBuf {
    let root = unique_temp();
    let mut store = ProjectStore::create(
        &root,
        "layout-route-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    let mut project = store.project().clone();
    for library in libraries {
        project = project
            .with_library_added(*library)
            .unwrap()
            .with_cell_added(library, "inv")
            .unwrap()
            .with_view_added(library, "inv", "layout", "layout")
            .unwrap();
    }
    store.save(project).unwrap();
    drop(store);
    assert_eq!(LayoutStore::save_at(&root, 0, layout).unwrap(), 1);
    icstudio_schematic::SchematicStore::save(&root, 0, schematic).unwrap();
    if !libraries.is_empty() {
        let snapshot = ProjectStore::open(&root).unwrap().snapshot();
        let mut links = ViewLinks::new();
        for library in libraries {
            links
                .link(
                    &snapshot,
                    library,
                    "inv",
                    "layout",
                    ViewLink::new(LinkKind::Layout, layout.name.clone()).unwrap(),
                )
                .unwrap();
        }
        links.save_to(&root).unwrap();
    }
    if !assignments.is_empty() {
        let mut registry = LibraryTechnologies::load(&root).unwrap();
        for (library, technology) in assignments {
            registry.set(library, technology).unwrap();
        }
        registry.save_to(&root).unwrap();
    }
    root
}

/// Routes the wall layout on `root` (`width:40`, `viaCost:0`,
/// `layer:"1/0"`) and returns the committed wires and via extents,
/// asserting the single-revision success and no provenance member.
fn run_library_rung_wall_route(root: &std::path::Path) -> (Vec<CommittedWire>, Vec<i64>) {
    let server = McpServer::new(root.to_path_buf(), Some(root.to_path_buf()));
    let responses = serve(
        &server,
        &[tool_call(
            400,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\",\"viaCost\":0,\"width\":40}",
        )],
    );
    let reported = structured(&responses[0]).clone();
    assert_eq!(
        route_string_array(reported.get("routed").expect("routed")),
        ["out"],
        "{reported:?}"
    );
    assert_eq!(reported.get("revision").unwrap().as_i64(), Some(2));
    assert!(
        reported.get("attached").is_none() && reported.get("technology").is_none(),
        "no provenance member is added to the output: {reported:?}"
    );
    // TOP originally held the wall plus the dummy (3,2) shape.
    let (wires, via_extents) = route_committed(root, "route", 2);
    assert!(
        !via_extents.is_empty(),
        "the wall detour goes through a via: {wires:?}"
    );
    (wires, via_extents)
}

#[test]
fn layout_route_library_rung_refines_routing_via_sizes() {
    // Linked layout + library technology, no sidecar and no
    // workspace attachment: the library rung alone supplies the
    // LEF, so the via rectangles carry its 100-DBU CUT size (not
    // the typed width 40) while the wires keep the typed width.
    let root = linked_route_project(
        &library_rung_wall_layout(),
        &route_single_schematic(),
        &["analog"],
        &[("analog", "routetech")],
    );
    store_library_rung_technologies(&root);
    let (wires, via_extents) = run_library_rung_wall_route(&root);
    assert!(
        via_extents
            .iter()
            .all(|extent| *extent == ATTACHED_ROUTE_VIA_SIZE_DBU),
        "library rung gives the 100-DBU CUT size: {via_extents:?}"
    );
    assert!(
        wires.iter().all(|(_, _, width)| *width == 40),
        "the typed width still draws the wires: {wires:?}"
    );
}

#[test]
fn layout_route_sidecar_beats_library_and_library_beats_workspace() {
    let run = |libraries: &[&str],
               assignments: &[(&str, &str)],
               workspace: Option<&str>,
               sidecar: Option<&str>|
     -> Vec<i64> {
        let root = linked_route_project(
            &library_rung_wall_layout(),
            &route_single_schematic(),
            libraries,
            assignments,
        );
        store_library_rung_technologies(&root);
        if let Some(name) = workspace {
            attach_technology(&root, name);
        }
        if let Some(name) = sidecar {
            LayoutStore::set_technology(&root, "route", Some(name)).unwrap();
        }
        run_library_rung_wall_route(&root).1
    };
    // Library (100) beats a valid workspace attachment (300).
    let extents = run(
        &["analog"],
        &[("analog", "routetech")],
        Some("bigtech"),
        None,
    );
    assert!(
        extents.iter().all(|extent| *extent == 100),
        "library rung wins over workspace: {extents:?}"
    );
    // Sidecar (200) beats both the library (100) and workspace (300).
    let extents = run(
        &["analog"],
        &[("analog", "routetech")],
        Some("bigtech"),
        Some("midtech"),
    );
    assert!(
        extents.iter().all(|extent| *extent == 200),
        "sidecar wins over library and workspace: {extents:?}"
    );
    // Unlinked (no libraries in the snapshot, no view links) with a
    // stale registry assignment: the assignment is ignored and the
    // workspace attachment (300) supplies the LEF, as in the
    // existing workspace-only route tests.
    let extents = run(&[], &[("analog", "routetech")], Some("bigtech"), None);
    assert!(
        extents.iter().all(|extent| *extent == 300),
        "unlinked layout falls through to the workspace rung: {extents:?}"
    );
}

#[test]
fn layout_route_ambiguous_library_link_is_named_error_and_routes_nothing() {
    // The layout is linked from two libraries whose assignments
    // name different technologies: the helper's ambiguous error
    // surfaces verbatim as `-32001`, with no fallback to the valid
    // workspace attachment, and nothing is routed.
    let root = linked_route_project(
        &library_rung_wall_layout(),
        &route_single_schematic(),
        &["analog", "digital"],
        &[("analog", "routetech"), ("digital", "bigtech")],
    );
    store_library_rung_technologies(&root);
    attach_technology(&root, "midtech");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            401,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\",\"viaCost\":0,\"width\":40}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(
        error_message(&responses[0]),
        "layout 'route' is linked from multiple libraries with different \
         attached technologies: analog=routetech, digital=bigtech"
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed for an ambiguous library rung");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 2, "only wall + dummy");
}

#[test]
fn layout_route_snapshot_absent_skips_library_rung_and_still_routes() {
    // Snapshot-absent decision: a project with stored layout and
    // schematic but no `project.icst` at all routes successfully —
    // the library rung is skipped silently (empty project) and
    // the workspace attachment still supplies the LEF.
    let root = unique_temp();
    assert!(!ProjectStore::snapshot_path(&root).exists());
    assert_eq!(
        LayoutStore::save_at(&root, 0, &library_rung_wall_layout()).unwrap(),
        1
    );
    icstudio_schematic::SchematicStore::save(&root, 0, &route_single_schematic()).unwrap();
    store_route_technology(&root);
    attach_technology(&root, "routetech");
    let (_, via_extents) = run_library_rung_wall_route(&root);
    assert!(
        via_extents
            .iter()
            .all(|extent| *extent == ATTACHED_ROUTE_VIA_SIZE_DBU),
        "snapshot-less route still refinines via the workspace rung: {via_extents:?}"
    );
    assert!(
        !ProjectStore::snapshot_path(&root).exists(),
        "routing a snapshot-less project creates no snapshot"
    );

    // Snapshot-less with nothing attached at any rung: the typed
    // width is the synthesized via size, exactly as before.
    let root = unique_temp();
    assert_eq!(
        LayoutStore::save_at(&root, 0, &library_rung_wall_layout()).unwrap(),
        1
    );
    icstudio_schematic::SchematicStore::save(&root, 0, &route_single_schematic()).unwrap();
    let (_, via_extents) = run_library_rung_wall_route(&root);
    assert!(
        via_extents.iter().all(|extent| *extent == 40),
        "snapshot-less unattached route keeps the typed via size: {via_extents:?}"
    );
}

#[test]
fn layout_route_malformed_snapshot_is_named_error_and_routes_nothing() {
    // A present-but-malformed snapshot is a named `-32001` (the
    // snapshot loader's wording), even with a valid workspace
    // attachment recorded: the library-rung inputs load before
    // the resolver runs, and nothing is routed.
    let root = layout_route_project(&library_rung_wall_layout(), &route_single_schematic());
    store_route_technology(&root);
    attach_technology(&root, "routetech");
    std::fs::write(
        ProjectStore::snapshot_path(&root),
        "not a project snapshot\n",
    )
    .unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            402,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\"}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    let message = error_message(&responses[0]);
    assert!(
        message.contains("invalid project"),
        "malformed snapshot wording verbatim: {message}"
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed for a malformed snapshot");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 2, "only wall + dummy");
}

/// Sets the per-cell registry assignment `(library, cell)` of `root`.
fn set_cell_technology_assignment(
    root: &std::path::Path,
    library: &str,
    cell: &str,
    technology: &str,
) {
    let mut registry = LibraryTechnologies::load(root).unwrap();
    registry.set_cell(library, cell, technology).unwrap();
    registry.save_to(root).unwrap();
}

#[test]
fn layout_route_cell_rung_precedence_sidecar_beats_cell_beats_library_beats_workspace() {
    let run = |library_tech: &str,
               cell_tech: &str,
               workspace: Option<&str>,
               sidecar: Option<&str>|
     -> Vec<i64> {
        let root = linked_route_project(
            &library_rung_wall_layout(),
            &route_single_schematic(),
            &["analog"],
            &[("analog", library_tech)],
        );
        store_library_rung_technologies(&root);
        set_cell_technology_assignment(&root, "analog", "inv", cell_tech);
        if let Some(name) = workspace {
            attach_technology(&root, name);
        }
        if let Some(name) = sidecar {
            LayoutStore::set_technology(&root, "route", Some(name)).unwrap();
        }
        run_library_rung_wall_route(&root).1
    };
    // Cell (200) beats library (100) and workspace (300) geometrically.
    let extents = run("routetech", "midtech", Some("bigtech"), None);
    assert!(
        extents.iter().all(|extent| *extent == 200),
        "cell rung wins over library and workspace: {extents:?}"
    );
    // Sidecar (100) beats cell (300), library (200), and workspace (200).
    let extents = run("midtech", "bigtech", Some("midtech"), Some("routetech"));
    assert!(
        extents.iter().all(|extent| *extent == 100),
        "sidecar wins over cell, library, and workspace: {extents:?}"
    );
}

#[test]
fn layout_route_ambiguous_cell_link_is_named_error_and_routes_nothing() {
    // The layout is linked from two cells whose cell-rung assignments
    // name different technologies: the shared resolver's ambiguous
    // error surfaces verbatim as `-32001`, with no fallback to the
    // (agreeing) library rung or the valid workspace attachment, and
    // nothing is routed.
    let root = linked_route_project(
        &library_rung_wall_layout(),
        &route_single_schematic(),
        &["analog", "digital"],
        &[("analog", "routetech"), ("digital", "routetech")],
    );
    store_library_rung_technologies(&root);
    set_cell_technology_assignment(&root, "analog", "inv", "routetech");
    set_cell_technology_assignment(&root, "digital", "inv", "bigtech");
    attach_technology(&root, "midtech");
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            403,
            "layout.route",
            "{\"layout\":\"route\",\"schematic\":\"probe\",\"net\":\"out\",\"layer\":\"1/0\",\"viaCost\":0,\"width\":40}",
        )],
    );
    assert_eq!(error_code(&responses[0]), -32001, "{responses:?}");
    assert_eq!(
        error_message(&responses[0]),
        "layout 'route' is linked from multiple libraries with different \
         attached technologies: analog/inv=routetech, digital/inv=bigtech"
    );
    let (on_disk, revision) = LayoutStore::open(&root, "route").unwrap();
    assert_eq!(revision, 1, "nothing routed for an ambiguous cell rung");
    assert_eq!(on_disk.cells["TOP"].shapes.len(), 2, "only wall + dummy");
}
