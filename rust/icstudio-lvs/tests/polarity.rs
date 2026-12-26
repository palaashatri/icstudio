//! Transistor polarity: with an `nwell` layer in the deck, a channel inside
//! the well is PMOS and one outside is NMOS, and the netlist must agree.

use std::collections::BTreeMap;

use icstudio_lvs::{LvsReport, RuleDeck, run};
use icstudio_netlist::SpiceParser;
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};

const METAL: u16 = 10;
const VIA: u16 = 11;
const POLY: u16 = 12;
const DIFF: u16 = 13;
const NWELL: u16 = 20;

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

/// An inverter with the upper transistor in `well`.
fn layout(well: Option<(i64, i64, i64, i64)>) -> Layout {
    let mut shapes = vec![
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
        shape(14, 50, 310, 60, 320),
        shape(15, 5, 150, 15, 160),
        shape(16, 100, 205, 110, 215),
        shape(17, 100, 5, 110, 15),
    ];
    if let Some((a, b, c, d)) = well {
        shapes.push(shape(NWELL, a, b, c, d));
    }
    let cell = LayoutCell {
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
        labels: Vec::new(),
    };
    Layout {
        name: "inv".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), cell)]),
    }
}

fn deck(extra: &str) -> RuleDeck {
    RuleDeck::compile(&format!(
        "ICSTUDIO_LVS\t1\nconductor\tMETAL\t{METAL}\t0\ncontact\tVIA\t{VIA}\t0\n\
         gate\tPOLY\t{POLY}\t0\ndiff\tDIFF\t{DIFF}\t0\nlabel\tin\t14\t0\n\
         label\tout\t15\t0\nlabel\tvdd\t16\t0\nlabel\tvss\t17\t0\n{extra}"
    ))
    .unwrap()
}

const NWELL_LINE: &str = "nwell\tNWELL\t20\t0\n";
const UPPER: Option<(i64, i64, i64, i64)> = Some((-10, 180, 130, 320));

fn check(upper: &str, lower: &str, well: Option<(i64, i64, i64, i64)>, extra: &str) -> LvsReport {
    let netlist = SpiceParser::parse(&format!(
        "inv\n.subckt inv in out vdd vss\nM1 out in vdd vdd {upper} w=100n l=10n\n\
         M2 out in vss vss {lower} w=100n l=10n\n.ends inv\n"
    ))
    .unwrap();
    run(&layout(well), &netlist, &deck(extra)).unwrap()
}

fn messages(report: &LvsReport) -> String {
    report
        .mismatches
        .iter()
        .map(|mismatch| mismatch.detail.as_str())
        .collect::<Vec<_>>()
        .join("; ")
}

#[test]
fn matching_polarities_pass() {
    let report = check("pmos", "nmos", UPPER, NWELL_LINE);
    assert!(report.matched, "{}", messages(&report));
}

#[test]
fn swapped_polarities_fail() {
    let report = check("nmos", "pmos", UPPER, NWELL_LINE);
    // Devices pair by type, which puts them on the wrong supply nets.
    assert!(!report.matched);
    assert!(
        messages(&report).contains("anchored to"),
        "{}",
        messages(&report)
    );
}

#[test]
fn a_missing_well_fails_the_pmos() {
    let report = check("pmos", "nmos", None, NWELL_LINE);
    assert!(!report.matched);
    assert_eq!(report.matched_devices, 1, "{}", messages(&report));
}

#[test]
fn a_channel_across_the_well_edge_is_reported() {
    let report = check("pmos", "nmos", Some((55, 180, 130, 320)), NWELL_LINE);
    assert!(!report.matched);
    assert!(
        messages(&report).contains("well edge"),
        "{}",
        messages(&report)
    );
}

#[test]
fn foundry_model_names_need_a_declared_polarity() {
    let report = check("pfet_hvt", "nfet", UPPER, NWELL_LINE);
    assert!(!report.matched);
    assert!(
        messages(&report).contains("model 'pfet_hvt' has no declared polarity"),
        "{}",
        messages(&report)
    );
    let declared = format!("{NWELL_LINE}model\tpfet_hvt\tpmos\nmodel\tNFET\tnmos\n");
    let report = check("pfet_hvt", "nfet", UPPER, &declared);
    assert!(report.matched, "{}", messages(&report));
}

#[test]
fn a_deck_without_a_well_layer_still_ignores_polarity() {
    let report = check("nmos", "pmos", UPPER, "");
    assert!(report.matched, "{}", messages(&report));
}

#[test]
fn model_lines_are_validated() {
    for (line, needle) in [
        ("model\ta\tcmos\n", "nmos or pmos"),
        ("model\ta\n", "3 fields"),
        ("model\ta\tnmos\nmodel\tA\tpmos\n", "duplicate model"),
    ] {
        let text = format!("ICSTUDIO_LVS\t1\n{line}");
        let error = RuleDeck::compile(&text).unwrap_err();
        assert!(error.0.contains(needle), "{}", error.0);
    }
}
