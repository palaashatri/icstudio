//! PEX MCP surface: `pex.run`, persisted reports and back-annotated SPICE
//! text, bounded `icstudio://pex` resources, the 16-net cap, and the
//! documented error codes.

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

const METAL1: u16 = 1;
const LABEL: u16 = 5;

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-pex-{}-{}",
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

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn layout(name: &str, dbu_in_meters: f64, shapes: Vec<LayoutShape>) -> Layout {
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
        dbu_in_meters,
        top: "TOP".to_string(),
        cells,
    }
}

/// One 10 um x 1 um wire labelled `A` at a one-micrometre database unit.
fn wire_layout() -> Layout {
    layout(
        "wire_demo",
        1e-6,
        vec![shape(METAL1, 0, 0, 10, 1), shape(LABEL, 0, 0, 1, 1)],
    )
}

const WIRE_DECK: &str = "ICSTUDIO_PEX\t1\nconductor\tM1\t1\t0\t0.1\t1\nlabel\tA\t5\t0\n";

fn pex_arguments(
    layout: &str,
    deck: &str,
    schematic: Option<&str>,
    persist: Option<bool>,
) -> String {
    let schematic = schematic
        .map(|name| format!(",\"schematic\":\"{}\"", escape(name)))
        .unwrap_or_default();
    let persist = persist
        .map(|value| format!(",\"persist\":{value}"))
        .unwrap_or_default();
    format!(
        "{{\"layout\":\"{}\",\"rules\":\"{}\"{schematic}{persist}}}",
        escape(layout),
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

fn project_with(layout: &Layout) -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "pex-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    LayoutStore::save(&root, layout).unwrap();
    root
}

#[test]
fn pex_run_extracts_analytic_parasitics() {
    let root = project_with(&wire_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(
            1,
            "pex.run",
            &pex_arguments("wire_demo", WIRE_DECK, None, None),
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("layout").unwrap().as_str(), Some("wire_demo"));
    assert_eq!(summary.get("nets").unwrap().as_i64(), Some(1));
    assert_eq!(summary.get("totalResistance").unwrap().as_f64(), Some(1.0));
    assert_eq!(
        summary.get("totalGroundCapacitance").unwrap().as_f64(),
        Some(10.0)
    );
    assert_eq!(summary.get("totalCoupling").unwrap().as_f64(), Some(0.0));
    let per_net = summary.get("perNet").unwrap().as_array().unwrap();
    assert_eq!(per_net.len(), 1);
    assert_eq!(per_net[0].get("net").unwrap().as_str(), Some("A"));
    assert_eq!(per_net[0].get("resistance").unwrap().as_f64(), Some(1.0));
    assert_eq!(
        per_net[0].get("groundCapacitance").unwrap().as_f64(),
        Some(10.0)
    );
    assert_eq!(per_net[0].get("couplingCount").unwrap().as_i64(), Some(0));
    assert!(summary.get("persistedRun").is_none());
    assert!(!root.join(".icstudio/pex").exists());
}

#[test]
fn pex_persist_round_trips_through_the_bounded_resource() {
    let root = project_with(&wire_layout());
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = pex_arguments("wire_demo", WIRE_DECK, None, Some(true));
    let responses = serve(&server, &[tool_call(2, "pex.run", &arguments)]);
    let run = persisted_run(structured(&responses[0]));
    assert_eq!(run.len(), 16, "{run}");
    assert!(run.bytes().all(|byte| byte.is_ascii_hexdigit()), "{run}");

    // The full report is on disk; the resource read is bounded.
    let report_path = root.join(".icstudio/pex").join(&run).join("report.json");
    let full = parse(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(full.get("nets").unwrap().as_i64(), Some(1));
    let full_net = &full.get("perNet").unwrap().as_array().unwrap()[0];
    assert!(full_net.get("coupling").is_some());
    assert_eq!(full_net.get("shapes").unwrap().as_i64(), Some(1));

    let pex_uri = format!("icstudio://pex/{run}");
    let responses = serve(
        &server,
        &[
            resources_list(3),
            resource_read(4, "icstudio://pex"),
            resource_read(5, &pex_uri),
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
    assert!(uris.contains(&"icstudio://pex"));
    assert!(uris.contains(&pex_uri.as_str()));

    let index = parse(&resource_text(&responses[1])).unwrap();
    assert_eq!(
        index.get("runIds").unwrap().as_array().unwrap()[0].as_str(),
        Some(run.as_str())
    );

    let body = parse(&resource_text(&responses[2])).unwrap();
    assert_eq!(body.get("layout").unwrap().as_str(), Some("wire_demo"));
    assert_eq!(body.get("nets").unwrap().as_i64(), Some(1));
    assert_eq!(body.get("totalResistance").unwrap().as_f64(), Some(1.0));
    assert_eq!(
        body.get("totalGroundCapacitance").unwrap().as_f64(),
        Some(10.0)
    );
    let net = &body.get("perNet").unwrap().as_array().unwrap()[0];
    assert_eq!(net.get("net").unwrap().as_str(), Some("A"));
    assert_eq!(net.get("couplingCount").unwrap().as_i64(), Some(0));
    assert!(net.get("coupling").is_none(), "bounded read drops the map");

    // The run id is deterministic for the same layout bytes and deck.
    let responses = serve(&server, &[tool_call(6, "pex.run", &arguments)]);
    assert_eq!(persisted_run(structured(&responses[0])), run);
}

#[test]
fn pex_persist_writes_the_back_annotated_spice_text() {
    let root = project_with(&wire_layout());
    // Net A is the extracted wire; net B is outside the layout.
    let schematic = Schematic::new("wire")
        .unwrap()
        .with_port("A")
        .unwrap()
        .with_port("B")
        .unwrap()
        .with_instance(
            Instance::primitive(
                "R1",
                DeviceKind::Resistor,
                vec!["A".to_string(), "B".to_string()],
                "1k",
            )
            .unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &schematic).unwrap();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let arguments = pex_arguments("wire_demo", WIRE_DECK, Some("wire"), Some(true));
    let responses = serve(&server, &[tool_call(7, "pex.run", &arguments)]);
    let run = persisted_run(structured(&responses[0]));
    let annotated = root
        .join(".icstudio/pex")
        .join(&run)
        .join("backannotated.spice");
    let text = std::fs::read_to_string(&annotated).unwrap();
    assert!(text.contains(".subckt wire A B"), "{text}");
    // The original device moved to the extracted node, which carries the
    // series resistor and the ground capacitance.
    assert!(text.contains("R1 A#par B 1k"), "{text}");
    assert!(text.contains("Rpar_A A A#par 1"), "{text}");
    assert!(text.contains("Cgnd_A A#par 0 10"), "{text}");
}

#[test]
fn bounded_pex_reads_cap_nets_at_16() {
    // Twenty isolated wires: twenty nets, each with resistance and capacitance.
    let shapes = (0..20)
        .map(|index| shape(METAL1, index * 100, 0, index * 100 + 10, 1))
        .collect();
    let root = project_with(&layout("many", 1e-6, shapes));
    let deck = "ICSTUDIO_PEX\t1\nconductor\tM1\t1\t0\t0.1\t1\n";
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[tool_call(
            8,
            "pex.run",
            &pex_arguments("many", deck, None, Some(true)),
        )],
    );
    let summary = structured(&responses[0]);
    assert_eq!(summary.get("nets").unwrap().as_i64(), Some(20));
    assert_eq!(summary.get("totalResistance").unwrap().as_f64(), Some(20.0));
    assert_eq!(
        summary.get("totalGroundCapacitance").unwrap().as_f64(),
        Some(200.0)
    );
    assert_eq!(summary.get("perNet").unwrap().as_array().unwrap().len(), 16);

    let run = persisted_run(summary);
    let responses = serve(
        &server,
        &[resource_read(9, &format!("icstudio://pex/{run}"))],
    );
    let body = parse(&resource_text(&responses[0])).unwrap();
    assert_eq!(body.get("nets").unwrap().as_i64(), Some(20));
    assert_eq!(body.get("perNet").unwrap().as_array().unwrap().len(), 16);
}

#[test]
fn unknown_pex_run_is_an_unknown_resource() {
    let root = project_with(&wire_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            resource_read(10, "icstudio://pex/nope"),
            // A run id is one path component: traversal is unknown, not opened.
            resource_read(11, "icstudio://pex/../../escape"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32002);
    assert_eq!(error_code(&responses[1]), -32002);

    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[
            resource_read(12, "icstudio://pex"),
            resource_read(13, "icstudio://pex/any"),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    assert_eq!(error_code(&responses[1]), -32003);
}

#[test]
fn pex_errors_map_to_the_documented_codes() {
    // No active project.
    let server = McpServer::new(unique_temp(), None);
    let responses = serve(
        &server,
        &[tool_call(
            14,
            "pex.run",
            &pex_arguments("wire_demo", WIRE_DECK, None, None),
        )],
    );
    assert_eq!(error_code(&responses[0]), -32003);

    let root = project_with(&wire_layout());
    let server = McpServer::new(root.clone(), Some(root));
    let responses = serve(
        &server,
        &[
            // Missing required parameters.
            tool_call(15, "pex.run", "{\"layout\":\"wire_demo\"}"),
            tool_call(16, "pex.run", "{\"rules\":\"ICSTUDIO_PEX\\t1\"}"),
            // A non-boolean persist is invalid.
            tool_call(
                17,
                "pex.run",
                &pex_arguments("wire_demo", WIRE_DECK, None, None).replacen(
                    "}",
                    ",\"persist\":\"yes\"}",
                    1,
                ),
            ),
            // Unknown stored layout.
            tool_call(
                18,
                "pex.run",
                &pex_arguments("missing", WIRE_DECK, None, None),
            ),
            // Bad decks: missing header, then an unknown directive.
            tool_call(
                19,
                "pex.run",
                &pex_arguments("wire_demo", "conductor\tM1\t1\t0\t0.1\t1", None, None),
            ),
            tool_call(
                20,
                "pex.run",
                &pex_arguments(
                    "wire_demo",
                    "ICSTUDIO_PEX\t1\nbogus\tM1\t1\t0\n",
                    None,
                    None,
                ),
            ),
            // Unknown schematic.
            tool_call(
                21,
                "pex.run",
                &pex_arguments("wire_demo", WIRE_DECK, Some("missing"), None),
            ),
        ],
    );
    assert_eq!(error_code(&responses[0]), -32602);
    assert_eq!(error_code(&responses[1]), -32602);
    assert_eq!(error_code(&responses[2]), -32602);
    assert_eq!(error_code(&responses[3]), -32001);
    assert_eq!(error_code(&responses[4]), -32001);
    assert!(error_message(&responses[4]).contains("line 1"));
    assert_eq!(error_code(&responses[5]), -32001);
    assert!(error_message(&responses[5]).contains("line 2"));
    assert!(error_message(&responses[5]).contains("unknown directive 'bogus'"));
    assert_eq!(error_code(&responses[6]), -32001);
}
