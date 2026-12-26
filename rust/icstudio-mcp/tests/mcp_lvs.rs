//! LVS MCP surface: `lvs.run`, persisted reports, bounded `icstudio://lvs`
//! resources, the 16-mismatch cap, and the documented error codes.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, escape, parse};
use icstudio_project::{
    Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, ProjectStore, Rect,
};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

const METAL: u16 = 10;
const VIA: u16 = 11;
const POLY: u16 = 12;
const DIFF: u16 = 13;
const LABEL_IN: u16 = 14;
const LABEL_OUT: u16 = 15;
const LABEL_VDD: u16 = 16;
const LABEL_VSS: u16 = 17;

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-lvs-{}-{}",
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

fn resource_read(id: u64, uri: &str) -> String {
    format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"resources/read\",\"params\":{{\"uri\":\"{uri}\"}}}}"
    )
}

fn resources_list(id: u64) -> String {
    format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"resources/list\",\"params\":{{}}}}")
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

fn resource_text(response: &JsonValue) -> String {
    response
        .get("result")
        .expect("successful resource read")
        .get("contents")
        .expect("contents")
        .as_array()
        .expect("contents array")[0]
        .get("text")
        .and_then(JsonValue::as_str)
        .expect("text body")
        .to_string()
}

fn shape(layer: u16, datatype: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn layout(name: &str, shapes: Vec<LayoutShape>) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
    };
    let mut cells = BTreeMap::new();
    cells.insert("TOP".to_string(), cell);
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    }
}

fn deck() -> String {
    format!(
        "ICSTUDIO_LVS\t1\nconductor\tMETAL\t{METAL}\t0\ncontact\tVIA\t{VIA}\t0\n\
gate\tPOLY\t{POLY}\t0\ndiff\tDIFF\t{DIFF}\t0\n\
label\tin\t{LABEL_IN}\t0\nlabel\tout\t{LABEL_OUT}\t0\n\
label\tvdd\t{LABEL_VDD}\t0\nlabel\tvss\t{LABEL_VSS}\t0\n"
    )
}

/// Shared poly gate crossing an NMOS and a PMOS diffusion, contacted to
/// metal `in`, `out`, `vdd`, and `vss`, with labels on every metal net.
fn inverter_shapes() -> Vec<LayoutShape> {
    vec![
        shape(POLY, 0, 50, -20, 60, 330),
        shape(DIFF, 0, 0, 0, 120, 100),
        shape(DIFF, 0, 0, 200, 120, 300),
        shape(VIA, 0, 10, 10, 20, 20),
        shape(VIA, 0, 100, 10, 110, 20),
        shape(VIA, 0, 10, 210, 20, 220),
        shape(VIA, 0, 100, 210, 110, 220),
        shape(VIA, 0, 50, 310, 60, 320),
        shape(METAL, 0, 0, 0, 20, 220),
        shape(METAL, 0, 95, 0, 115, 30),
        shape(METAL, 0, 95, 200, 115, 230),
        shape(METAL, 0, 45, 305, 65, 330),
        shape(LABEL_OUT, 0, 5, 150, 15, 160),
        shape(LABEL_VSS, 0, 100, 5, 110, 15),
        shape(LABEL_VDD, 0, 100, 205, 110, 215),
        shape(LABEL_IN, 0, 50, 310, 60, 320),
    ]
}

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn inverter_schematic() -> Schematic {
    Schematic::new("inv")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MP",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vdd", "vdd"]),
                "pmos",
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MN",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vss", "vss"]),
                "nmos",
            )
            .unwrap(),
        )
        .unwrap()
}

/// A stored inverter layout and schematic inside an openable project.
fn inverter_project(extra_layout: Option<&Layout>) -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "lvs-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    LayoutStore::save(&root, &layout("inv_layout", inverter_shapes())).unwrap();
    if let Some(extra) = extra_layout {
        LayoutStore::save(&root, extra).unwrap();
    }
    SchematicStore::save(&root, 0, &inverter_schematic()).unwrap();
    root
}

fn lvs_arguments(layout: &str, schematic: &str, deck: &str, persist: Option<bool>) -> String {
    let persist = persist
        .map(|value| format!(",\"persist\":{value}"))
        .unwrap_or_default();
    format!(
        "{{\"layout\":\"{}\",\"schematic\":\"{}\",\"rules\":\"{}\"{persist}}}",
        escape(layout),
        escape(schematic),
        escape(deck)
    )
}

fn persisted_run(summary: &JsonValue) -> String {
    summary
        .get("persistedRun")
        .and_then(JsonValue::as_str)
        .expect("persisted run id")
        .to_string()
}

#[test]
fn lvs_run_matches_the_inverter() {
    let root = inverter_project(None);
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "lvs.run",
            &lvs_arguments("inv_layout", "inv", &deck(), None),
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("layout").unwrap().as_str(), Some("inv_layout"));
    assert_eq!(summary.get("schematic").unwrap().as_str(), Some("inv"));
    assert_eq!(summary.get("matched").unwrap(), &JsonValue::Bool(true));
    assert_eq!(summary.get("extractedDevices").unwrap().as_i64(), Some(2));
    assert_eq!(summary.get("matchedDevices").unwrap().as_i64(), Some(2));
    assert_eq!(summary.get("mismatchCount").unwrap().as_i64(), Some(0));
    assert_eq!(
        summary.get("mismatches").unwrap().as_array().unwrap().len(),
        0
    );
    assert!(summary.get("persistedRun").is_none());
}

#[test]
fn lvs_run_summarizes_a_seeded_mutation() {
    // Remove the NMOS drain contact from the inverter layout.
    let mut shapes = inverter_shapes();
    let index = shapes
        .iter()
        .position(|shape| {
            shape.layer == VIA
                && shape.geometry == Geometry::Rectangle(Rect::new(10, 10, 20, 20).unwrap())
        })
        .unwrap();
    shapes.remove(index);
    let split = layout("split_layout", shapes);
    let root = inverter_project(Some(&split));
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            2,
            "lvs.run",
            &lvs_arguments("split_layout", "inv", &deck(), None),
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("matched").unwrap(), &JsonValue::Bool(false));
    assert!(summary.get("mismatchCount").unwrap().as_i64().unwrap() >= 1);
    let first = &summary.get("mismatches").unwrap().as_array().unwrap()[0];
    assert_eq!(first.get("kind").unwrap().as_str(), Some("net_mismatch"));
}

#[test]
fn lvs_persist_round_trips_through_the_bounded_resource() {
    let root = inverter_project(None);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = lvs_arguments("inv_layout", "inv", &deck(), Some(true));
    let responses = serve(&server, &[tool_call(3, "lvs.run", &arguments)]);
    let run = persisted_run(structured(&responses[0]));
    assert!(run.starts_with("inv_layout-inv-lvs-"), "{run}");
    assert_eq!(run.len(), "inv_layout-inv-lvs-".len() + 8, "{run}");

    // The full report is on disk; the resource read is bounded.
    let report_path = root.join(".icstudio/lvs").join(&run).join("report.json");
    let full = parse(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(full.get("matched").unwrap(), &JsonValue::Bool(true));
    assert_eq!(full.get("expectedDevices").unwrap().as_i64(), Some(2));
    assert!(full.get("netCorrespondence").is_some());

    let lvs_uri = format!("icstudio://lvs/{run}");
    let responses = serve(
        &server,
        &[
            resources_list(4),
            resource_read(5, "icstudio://lvs"),
            resource_read(6, &lvs_uri),
        ],
    );
    let uris: Vec<&str> = responses[0]
        .get("result")
        .unwrap()
        .get("resources")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|resource| resource.get("uri"))
        .filter_map(JsonValue::as_str)
        .collect();
    assert!(uris.contains(&"icstudio://lvs"));
    assert!(uris.contains(&lvs_uri.as_str()));

    let index = parse(&resource_text(&responses[1])).unwrap();
    assert_eq!(
        index.get("runIds").unwrap().as_array().unwrap()[0].as_str(),
        Some(run.as_str())
    );

    let body = parse(&resource_text(&responses[2])).unwrap();
    assert_eq!(body.get("layout").unwrap().as_str(), Some("inv_layout"));
    assert_eq!(body.get("schematic").unwrap().as_str(), Some("inv"));
    assert_eq!(body.get("matched").unwrap(), &JsonValue::Bool(true));
    assert_eq!(body.get("extractedDevices").unwrap().as_i64(), Some(2));
    assert_eq!(body.get("matchedDevices").unwrap().as_i64(), Some(2));
    assert_eq!(body.get("mismatchCount").unwrap().as_i64(), Some(0));

    // The run id is deterministic for the same layout, schematic, and deck.
    let responses = serve(&server, &[tool_call(7, "lvs.run", &arguments)]);
    assert_eq!(persisted_run(structured(&responses[0])), run);
}

#[test]
fn bounded_lvs_reads_cap_mismatches_at_16() {
    // One gate crossing twenty diffusion bars: twenty extracted MOSFETs.
    let mut shapes = vec![shape(POLY, 0, 50, -20, 60, 2020)];
    for index in 0..20 {
        shapes.push(shape(DIFF, 0, 0, index * 100, 120, index * 100 + 50));
    }
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "cap-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    LayoutStore::save(&root, &layout("many", shapes)).unwrap();
    let resistor = Schematic::new("one_resistor")
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["a", "b"]), "1k").unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &resistor).unwrap();

    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            8,
            "lvs.run",
            &lvs_arguments("many", "one_resistor", &deck(), Some(true)),
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("matched").unwrap(), &JsonValue::Bool(false));
    assert_eq!(summary.get("extractedDevices").unwrap().as_i64(), Some(20));
    assert_eq!(summary.get("matchedDevices").unwrap().as_i64(), Some(0));
    assert_eq!(summary.get("mismatchCount").unwrap().as_i64(), Some(21));
    assert_eq!(
        summary.get("mismatches").unwrap().as_array().unwrap().len(),
        16
    );

    let run = persisted_run(summary);
    let responses = serve(
        &server,
        &[resource_read(9, &format!("icstudio://lvs/{run}"))],
    );
    let body = parse(&resource_text(&responses[0])).unwrap();
    assert_eq!(body.get("mismatchCount").unwrap().as_i64(), Some(21));
    assert_eq!(
        body.get("mismatches").unwrap().as_array().unwrap().len(),
        16
    );
}

#[test]
fn unknown_lvs_run_is_an_unknown_resource() {
    let root = inverter_project(None);
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            resource_read(10, "icstudio://lvs/nope-lvs-00000000"),
            // A run id is one path component: traversal is unknown, not opened.
            resource_read(11, "icstudio://lvs/../../escape"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32002);
    assert_eq!(error_code(&responses[1]), -32002);
}

#[test]
fn lvs_errors_map_to_the_documented_codes() {
    // No active project.
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            tool_call(
                12,
                "lvs.run",
                &lvs_arguments("inv_layout", "inv", &deck(), None),
            ),
            resource_read(13, "icstudio://lvs"),
            resource_read(14, "icstudio://lvs/any-lvs-00000000"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32003);
    assert_eq!(error_code(&responses[2]), -32003);

    let root = inverter_project(None);
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            // Missing required parameters.
            tool_call(15, "lvs.run", "{\"layout\":\"inv_layout\"}"),
            tool_call(
                16,
                "lvs.run",
                "{\"layout\":\"inv_layout\",\"schematic\":\"inv\"}",
            ),
            // A non-boolean persist is invalid.
            tool_call(
                17,
                "lvs.run",
                "{\"layout\":\"inv_layout\",\"schematic\":\"inv\",\"rules\":\"x\",\"persist\":\"yes\"}",
            ),
            // Unknown stored layout and schematic.
            tool_call(
                18,
                "lvs.run",
                &lvs_arguments("missing", "inv", &deck(), None),
            ),
            tool_call(
                19,
                "lvs.run",
                &lvs_arguments("inv_layout", "missing", &deck(), None),
            ),
            // Bad deck: missing header, then an unknown directive.
            tool_call(
                20,
                "lvs.run",
                &lvs_arguments("inv_layout", "inv", "conductor\tM1\t1\t0", None),
            ),
            tool_call(
                21,
                "lvs.run",
                &lvs_arguments(
                    "inv_layout",
                    "inv",
                    "ICSTUDIO_LVS\t1\nbogus\tM1\t1\t0\n",
                    None,
                ),
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert_eq!(error_code(&responses[1]), -32602);
    assert_eq!(error_code(&responses[2]), -32602);
    assert_eq!(error_code(&responses[3]), -32001);
    assert_eq!(error_code(&responses[4]), -32001);
    assert_eq!(error_code(&responses[5]), -32001);
    assert!(error_message(&responses[5]).contains("line 1"));
    assert_eq!(error_code(&responses[6]), -32001);
    assert!(error_message(&responses[6]).contains("line 2"));
    assert!(error_message(&responses[6]).contains("unknown directive 'bogus'"));
}

#[test]
fn a_background_lvs_run_finishes_with_a_readable_report() {
    let root = inverter_project(None);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments =
        lvs_arguments("inv_layout", "inv", &deck(), None).replacen('{', "{\"background\":true,", 1);
    let launched = serve(&server, &[tool_call(1, "lvs.run", &arguments)]);
    let job = structured(&launched[0]).get("jobId").unwrap();
    assert_eq!(job.as_str(), Some("lvs-1"));
    let status = icstudio_mcp::jobs::JobRegistry::status(&root, "lvs-1").unwrap();
    let run = status.detail.strip_prefix("persistedRun ").unwrap();
    let read = serve(
        &server,
        &[resource_read(2, &format!("icstudio://lvs/{run}"))],
    );
    assert!(resource_text(&read[0]).contains("\"matched\":true"));
    let _ = std::fs::remove_dir_all(root);
}
