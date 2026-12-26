//! Tapeout MCP surface: `tapeout.package` writes the deterministic package and
//! `tapeout.verify` returns the bounded signoff gate summary.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_mcp::McpServer;
use icstudio_platform::json::{JsonValue, parse};
use icstudio_project::{
    Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, ObjectId, ProjectStore, Rect,
};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-mcp-tapeout-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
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

const METAL: u16 = 10;
const VIA: u16 = 11;
const POLY: u16 = 12;
const DIFF: u16 = 13;
const LABEL_IN: u16 = 14;
const LABEL_OUT: u16 = 15;
const LABEL_VDD: u16 = 16;
const LABEL_VSS: u16 = 17;

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn inverter_shapes() -> Vec<LayoutShape> {
    vec![
        shape(POLY, 50, -20, 60, 330),
        shape(DIFF, 0, 0, 120, 100),
        shape(DIFF, 0, 200, 120, 300),
        shape(VIA, 10, 10, 20, 20),
        shape(VIA, 100, 10, 110, 20),
        shape(VIA, 10, 210, 20, 220),
        shape(VIA, 100, 210, 110, 220),
        shape(VIA, 50, 310, 60, 320),
        shape(METAL, 0, 0, 20, 220),
        shape(METAL, 95, 0, 115, 30),
        shape(METAL, 95, 200, 115, 230),
        shape(METAL, 45, 305, 65, 330),
        shape(LABEL_OUT, 5, 150, 15, 160),
        shape(LABEL_VSS, 100, 5, 110, 15),
        shape(LABEL_VDD, 100, 205, 110, 215),
        shape(LABEL_IN, 50, 310, 60, 320),
    ]
}

fn layout(name: &str) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: inverter_shapes(),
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

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn inverter_schematic(name: &str) -> Schematic {
    Schematic::new(name)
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

fn write_report(root: &Path, kind: &str, run: &str, file: &str, text: &str) {
    let directory = root.join(".icstudio").join(kind).join(run);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(file), text).unwrap();
}

/// A project whose `demo` package is complete and verifies ready.
fn complete_project() -> PathBuf {
    let root = unique_temp();
    ProjectStore::create(
        &root,
        "tapeout-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    std::fs::write(root.join("Cargo.lock"), "version = 4\n").unwrap();
    let layout = layout("demo");
    LayoutStore::save(&root, &layout).unwrap();
    SchematicStore::save(&root, 0, &inverter_schematic("demo")).unwrap();

    let drc_deck = icstudio_drc::RuleDeck::compile(
        "ICSTUDIO_DRC\t1\nlayer\tM1\t10\t0\nrule\tW1\tmin_width\tM1\t10\n",
    )
    .unwrap();
    let drc = icstudio_drc::run(&layout, &drc_deck).unwrap();
    assert!(drc.violations.is_empty());
    write_report(
        &root,
        "drc",
        "demo-drc-00000000",
        "report.json",
        &drc.to_json(),
    );

    let library = icstudio_spice::schematic_library(&root).unwrap();
    let netlist = icstudio_schematic::netlist(&inverter_schematic("demo"), &library).unwrap();
    let lvs_deck = icstudio_lvs::RuleDeck::compile(
        "ICSTUDIO_LVS\t1\nconductor\tMETAL\t10\t0\ncontact\tVIA\t11\t0\n\
gate\tPOLY\t12\t0\ndiff\tDIFF\t13\t0\n\
label\tin\t14\t0\nlabel\tout\t15\t0\nlabel\tvdd\t16\t0\nlabel\tvss\t17\t0\n",
    )
    .unwrap();
    let lvs = icstudio_lvs::run(&layout, &netlist, &lvs_deck).unwrap();
    assert!(lvs.matched, "{lvs:?}");
    write_report(
        &root,
        "lvs",
        "demo-lvs-00000000",
        "report.json",
        &lvs.to_json(),
    );

    let pex_deck =
        icstudio_pex::PexRuleDeck::compile("ICSTUDIO_PEX\t1\nconductor\tM1\t10\t0\t0.1\t1.0\n")
            .unwrap();
    let pex = icstudio_pex::extract(&layout, &pex_deck).unwrap();
    write_report(
        &root,
        "pex",
        "demo-pex-00000000",
        "report.json",
        &pex.to_json(),
    );
    for (kind, run) in [
        ("fieldpex", "demo-em-00000000"),
        ("thermal", "demo-thermal-00000000"),
        ("reliability", "demo-rel-00000000"),
    ] {
        write_report(&root, kind, run, "result.json", "{\"mode\":\"steady\"}\n");
    }
    root
}

#[test]
fn tapeout_package_then_verify_is_ready() {
    let root = complete_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[
            tool_call(1, "tapeout.package", "{\"design\":\"demo\"}"),
            tool_call(2, "tapeout.verify", "{\"design\":\"demo\"}"),
        ],
    );
    let packaged = structured(&responses[0]);
    assert_eq!(
        packaged.get("design").and_then(JsonValue::as_str),
        Some("demo")
    );
    assert_eq!(packaged.get("files").and_then(JsonValue::as_i64), Some(9));
    let summary = structured(&responses[1]);
    assert_eq!(
        summary.get("ready"),
        Some(&JsonValue::Bool(true)),
        "{summary:?}"
    );
    assert_eq!(summary.get("allHashesMatch"), Some(&JsonValue::Bool(true)));
    assert_eq!(summary.get("drcClean"), Some(&JsonValue::Bool(true)));
    assert_eq!(summary.get("lvsMatched"), Some(&JsonValue::Bool(true)));
    assert_eq!(summary.get("gdsRoundTrip"), Some(&JsonValue::Bool(true)));
    assert_eq!(
        summary
            .get("reasons")
            .and_then(JsonValue::as_array)
            .map(<[JsonValue]>::len),
        Some(0)
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn tapeout_verify_before_package_is_an_error() {
    let root = complete_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(
        &server,
        &[tool_call(3, "tapeout.verify", "{\"design\":\"demo\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32001);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn tapeout_requires_an_active_project_and_a_design() {
    let root = unique_temp();
    let unconfigured = McpServer::new(root.clone(), None);
    let responses = serve(
        &unconfigured,
        &[tool_call(4, "tapeout.package", "{\"design\":\"demo\"}")],
    );
    assert_eq!(error_code(&responses[0]), -32003);
    let server = McpServer::new(root.clone(), Some(root.clone()));
    let responses = serve(&server, &[tool_call(5, "tapeout.package", "{}")]);
    assert_eq!(error_code(&responses[0]), -32602);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn hostile_design_names_are_rejected() {
    let root = complete_project();
    let server = McpServer::new(root.clone(), Some(root.clone()));
    for (id, design) in [(6, "../escape"), (7, ".."), (8, "/absolute")] {
        let responses = serve(
            &server,
            &[tool_call(
                id,
                "tapeout.package",
                &format!("{{\"design\":\"{design}\"}}"),
            )],
        );
        assert_eq!(error_code(&responses[0]), -32001, "{design}");
    }
    let _ = std::fs::remove_dir_all(root);
}
