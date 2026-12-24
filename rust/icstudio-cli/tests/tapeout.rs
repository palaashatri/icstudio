//! M8 tapeout evidence on the CLI: a complete package verifies ready, a
//! tampered file fails the hash gate, a missing report is a reason, and two
//! packaging runs produce byte-identical manifests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_project::{
    Geometry, Layout, LayoutCell, LayoutShape, LayoutStore, ObjectId, ProjectStore, Rect,
};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-cli-tapeout-{label}-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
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

/// Shared poly gate crossing an NMOS and a PMOS diffusion, contacted to metal
/// `in`, `out`, `vdd`, and `vss`, with labels on every metal net.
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
            .unwrap()
            .with_parameter("w", "100n")
            .unwrap()
            .with_parameter("l", "10n")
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
            .unwrap()
            .with_parameter("w", "100n")
            .unwrap()
            .with_parameter("l", "10n")
            .unwrap(),
        )
        .unwrap()
}

const DRC_DECK: &str = "ICSTUDIO_DRC\t1\nlayer\tM1\t10\t0\nlayer\tPOLY\t12\t0\n\
rule\tW1\tmin_width\tM1\t10\nrule\tS1\tmin_spacing\tM1\tM1\t10\n\
rule\tW2\tmin_width\tPOLY\t10\n";

const LVS_DECK: &str = "ICSTUDIO_LVS\t1\nconductor\tMETAL\t10\t0\ncontact\tVIA\t11\t0\n\
gate\tPOLY\t12\t0\ndiff\tDIFF\t13\t0\n\
label\tin\t14\t0\nlabel\tout\t15\t0\nlabel\tvdd\t16\t0\nlabel\tvss\t17\t0\n";

const PEX_DECK: &str = "ICSTUDIO_PEX\t1\nconductor\tM1\t10\t0\t0.1\t1.0\n";

fn write_report(root: &Path, kind: &str, run: &str, file: &str, text: &str) {
    let directory = root.join(".icstudio").join(kind).join(run);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join(file), text).unwrap();
}

/// A complete project: stored layout and schematic named `demo`, real clean
/// DRC and matching LVS reports, a real PEX report, placeholder EM/thermal/
/// reliability results, and a Cargo.lock.
fn complete_project(label: &str) -> PathBuf {
    let root = unique_temp(label);
    ProjectStore::create(
        &root,
        "tapeout-demo",
        ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    std::fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"alpha\"\nversion = \"1.0.0\"\n",
    )
    .unwrap();
    let layout = layout("demo");
    LayoutStore::save(&root, &layout).unwrap();
    let schematic = inverter_schematic("demo");
    SchematicStore::save(&root, 0, &schematic).unwrap();

    let drc_deck = icstudio_drc::RuleDeck::compile(DRC_DECK).unwrap();
    let drc = icstudio_drc::run(&layout, &drc_deck).unwrap();
    assert!(drc.violations.is_empty(), "{:?}", drc.violations);
    write_report(
        &root,
        "drc",
        "demo-drc-00000000",
        "report.json",
        &drc.to_json(),
    );

    let library = icstudio_spice::schematic_library(&root).unwrap();
    let netlist = icstudio_schematic::netlist(&schematic, &library).unwrap();
    let lvs_deck = icstudio_lvs::RuleDeck::compile(LVS_DECK).unwrap();
    let lvs = icstudio_lvs::run(&layout, &netlist, &lvs_deck).unwrap();
    assert!(lvs.matched, "{lvs:?}");
    write_report(
        &root,
        "lvs",
        "demo-lvs-00000000",
        "report.json",
        &lvs.to_json(),
    );

    let pex_deck = icstudio_pex::PexRuleDeck::compile(PEX_DECK).unwrap();
    let pex = icstudio_pex::extract(&layout, &pex_deck).unwrap();
    write_report(
        &root,
        "pex",
        "demo-pex-00000000",
        "report.json",
        &pex.to_json(),
    );

    write_report(
        &root,
        "fieldpex",
        "demo-em-00000000",
        "result.json",
        "{\"mode\":\"electrostatic\",\"conductors\":2}\n",
    );
    write_report(
        &root,
        "thermal",
        "demo-thermal-00000000",
        "result.json",
        "{\"mode\":\"steady\",\"maxRise\":1.0}\n",
    );
    write_report(
        &root,
        "reliability",
        "demo-rel-00000000",
        "result.json",
        "{\"worstLifetimeS\":1e8}\n",
    );
    root
}

fn package_path(root: &Path) -> PathBuf {
    root.join(".icstudio/tapeout/demo")
}

#[test]
fn a_complete_package_verifies_ready() {
    let root = complete_project("ready");
    let manifest = icstudio_cli::tapeout::package_design(&root, "demo").unwrap();
    assert_eq!(manifest.design, "demo");
    assert_eq!(manifest.files.len(), 9);
    let kinds: Vec<&str> = manifest.kinds().into_iter().collect();
    assert_eq!(
        kinds,
        [
            "drc",
            "em",
            "layout",
            "lvs",
            "models",
            "netlist",
            "pex",
            "reliability",
            "thermal"
        ]
    );
    let summary = icstudio_cli::tapeout::verify_design(&root, "demo").unwrap();
    assert!(summary.ready, "{summary:?}");
    assert!(summary.all_hashes_match);
    assert!(summary.drc_clean);
    assert!(summary.lvs_matched);
    assert!(summary.gds_round_trip);
    assert_eq!(summary.files, 9);
    assert!(summary.reasons.is_empty(), "{:?}", summary.reasons);
    assert!(package_path(&root).join("README.txt").is_file());
    assert!(package_path(&root).join("netlist.spice").is_file());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_tampered_file_fails_the_hash_gate() {
    let root = complete_project("tampered");
    icstudio_cli::tapeout::package_design(&root, "demo").unwrap();
    let report = package_path(&root).join("reports/pex.json");
    let mut bytes = std::fs::read(&report).unwrap();
    bytes.push(b' ');
    std::fs::write(&report, bytes).unwrap();
    let summary = icstudio_cli::tapeout::verify_design(&root, "demo").unwrap();
    assert!(!summary.all_hashes_match);
    assert!(!summary.ready);
    assert!(
        summary
            .reasons
            .iter()
            .any(|reason| reason == "size mismatch: reports/pex.json"),
        "{:?}",
        summary.reasons
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_missing_report_is_a_reason_not_ready() {
    let root = complete_project("missing");
    std::fs::remove_dir_all(root.join(".icstudio/thermal")).unwrap();
    icstudio_cli::tapeout::package_design(&root, "demo").unwrap();
    let summary = icstudio_cli::tapeout::verify_design(&root, "demo").unwrap();
    assert!(!summary.ready);
    assert!(
        summary
            .reasons
            .iter()
            .any(|reason| reason == "missing required kind: thermal"),
        "{:?}",
        summary.reasons
    );
    // The checklist records the gap too.
    let readme = std::fs::read_to_string(package_path(&root).join("README.txt")).unwrap();
    assert!(readme.contains("[ ] thermal"), "{readme}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_manifest_is_deterministic_across_runs() {
    let root = complete_project("deterministic");
    let first = icstudio_cli::tapeout::package_design(&root, "demo").unwrap();
    let manifest_first = std::fs::read(package_path(&root).join("manifest.json")).unwrap();
    let readme_first = std::fs::read(package_path(&root).join("README.txt")).unwrap();
    let report_first = std::fs::read(package_path(&root).join("reports/drc.json")).unwrap();
    let second = icstudio_cli::tapeout::package_design(&root, "demo").unwrap();
    assert_eq!(first, second);
    assert_eq!(
        manifest_first,
        std::fs::read(package_path(&root).join("manifest.json")).unwrap()
    );
    assert_eq!(
        readme_first,
        std::fs::read(package_path(&root).join("README.txt")).unwrap()
    );
    assert_eq!(
        report_first,
        std::fs::read(package_path(&root).join("reports/drc.json")).unwrap()
    );
    // No staging residue is left behind.
    let tapeout_root = root.join(".icstudio/tapeout");
    let entries: Vec<String> = std::fs::read_dir(&tapeout_root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(entries, ["demo"], "{entries:?}");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn the_cli_exposes_tapeout_package_and_verify() {
    let root = complete_project("cli");
    let path = root.to_string_lossy().to_string();
    let run = |arguments: &[&str]| {
        let arguments: Vec<String> = arguments.iter().map(|arg| arg.to_string()).collect();
        let mut out = Vec::new();
        let mut err = Vec::new();
        let status = icstudio_cli::run(&arguments, &mut out, &mut err);
        (
            status,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    };
    let (status, out, err) = run(&["tapeout", "package", "--path", &path, "--design", "demo"]);
    assert_eq!(status, 0, "{err}");
    assert!(out.contains("\"design\": \"demo\""), "{out}");
    let (status, out, err) = run(&["tapeout.verify", "--path", &path, "--design", "demo"]);
    assert_eq!(status, 0, "{err}");
    assert!(out.contains("\"ready\":true"), "{out}");

    // A not-ready package follows the `experiment check` shape: the
    // summary JSON on stdout carries the outcome and the status is
    // a silent 1 -- no stderr failure line (F9).
    let report = package_path(&root).join("reports/pex.json");
    let mut bytes = std::fs::read(&report).unwrap();
    bytes.push(b' ');
    std::fs::write(&report, bytes).unwrap();
    let (status, out, err) = run(&["tapeout.verify", "--path", &path, "--design", "demo"]);
    assert_eq!(status, 1);
    assert!(err.is_empty(), "{err}");
    assert!(out.contains("\"ready\":false"), "{out}");
    let _ = std::fs::remove_dir_all(root);
}
