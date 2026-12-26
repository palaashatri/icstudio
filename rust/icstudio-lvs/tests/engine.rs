//! End-to-end LVS: a hand-built inverter layout against an inverter netlist,
//! seeded mutations, and a hierarchical case with a rotated instance.

use std::collections::BTreeMap;

use icstudio_lvs::{LvsReport, MismatchKind, RuleDeck, TerminalRole, extract, run};
use icstudio_netlist::{Netlist, SpiceParser};
use icstudio_project::{Geometry, Instance, Layout, LayoutCell, LayoutShape, Rect, Transform};

const METAL: u16 = 10;
const VIA: u16 = 11;
const POLY: u16 = 12;
const DIFF: u16 = 13;

const LABEL_IN: u16 = 14;
const LABEL_OUT: u16 = 15;
const LABEL_VDD: u16 = 16;
const LABEL_VSS: u16 = 17;
const LABEL_D: u16 = 14;
const LABEL_G: u16 = 15;
const LABEL_S: u16 = 16;

/// A deck with one `label` directive per (name, layer) pair.
fn deck_with(labels: &[(&str, u16)]) -> RuleDeck {
    let mut text = format!(
        "ICSTUDIO_LVS\t1\nconductor\tMETAL\t{METAL}\t0\ncontact\tVIA\t{VIA}\t0\n\
gate\tPOLY\t{POLY}\t0\ndiff\tDIFF\t{DIFF}\t0\n"
    );
    for (name, layer) in labels {
        text.push_str(&format!("label\t{name}\t{layer}\t0\n"));
    }
    RuleDeck::compile(&text).unwrap()
}

fn inverter_deck() -> RuleDeck {
    deck_with(&[
        ("in", LABEL_IN),
        ("out", LABEL_OUT),
        ("vdd", LABEL_VDD),
        ("vss", LABEL_VSS),
    ])
}

fn shape(layer: u16, datatype: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn single_cell_layout(name: &str, shapes: Vec<LayoutShape>) -> Layout {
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

const INVERTER_SPICE: &str = "ICStudio inverter\n.subckt inv in out vdd vss\n\
M1 out in vdd vdd pmos w=100n l=10n\nM2 out in vss vss nmos w=100n l=10n\n.ends inv\n";

fn inverter_netlist() -> Netlist {
    SpiceParser::parse(INVERTER_SPICE).unwrap()
}

/// Shared poly gate crossing an NMOS and a PMOS diffusion, contacted to
/// metal `in`, `out`, `vdd`, and `vss`, with labels on every metal net.
fn inverter_shapes() -> Vec<LayoutShape> {
    vec![
        // Gate stripe.
        shape(POLY, 0, 50, -20, 60, 330),
        // NMOS and PMOS diffusion.
        shape(DIFF, 0, 0, 0, 120, 100),
        shape(DIFF, 0, 0, 200, 120, 300),
        // Contacts: NMOS left/right, PMOS left/right, gate.
        shape(VIA, 0, 10, 10, 20, 20),
        shape(VIA, 0, 100, 10, 110, 20),
        shape(VIA, 0, 10, 210, 20, 220),
        shape(VIA, 0, 100, 210, 110, 220),
        shape(VIA, 0, 50, 310, 60, 320),
        // Metal: shared drain, VSS, VDD, gate input.
        shape(METAL, 0, 0, 0, 20, 220),
        shape(METAL, 0, 95, 0, 115, 30),
        shape(METAL, 0, 95, 200, 115, 230),
        shape(METAL, 0, 45, 305, 65, 330),
        // Labels on the metal.
        shape(LABEL_OUT, 0, 5, 150, 15, 160),
        shape(LABEL_VSS, 0, 100, 5, 110, 15),
        shape(LABEL_VDD, 0, 100, 205, 110, 215),
        shape(LABEL_IN, 0, 50, 310, 60, 320),
    ]
}

fn kinds(report: &LvsReport) -> Vec<MismatchKind> {
    report.mismatches.iter().map(|m| m.kind).collect()
}

#[test]
fn inverter_layout_matches_the_inverter_netlist() {
    let layout = single_cell_layout("inv_layout", inverter_shapes());
    let report = run(&layout, &inverter_netlist(), &inverter_deck()).unwrap();
    assert!(report.matched, "{report:?}");
    assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
    assert_eq!(report.extracted_devices, 2);
    assert_eq!(report.expected_devices, 2);
    assert_eq!(report.matched_devices, 2);
    assert_eq!(report.net_correspondence.len(), 4);
    for net in ["in", "out", "vdd", "vss"] {
        assert_eq!(report.net_correspondence[net], net);
    }
    assert_eq!(report.device_correspondence.len(), 2);
    let pairs: Vec<&str> = report
        .device_correspondence
        .values()
        .map(String::as_str)
        .collect();
    assert!(pairs.contains(&"M1") && pairs.contains(&"M2"), "{pairs:?}");
}

#[test]
fn a_removed_contact_splits_a_net_and_is_diagnosed() {
    let mut shapes = inverter_shapes();
    // The NMOS drain contact is the first VIA at (10,10)-(20,20).
    let index = shapes
        .iter()
        .position(|shape| {
            shape.layer == VIA
                && shape.geometry == Geometry::Rectangle(Rect::new(10, 10, 20, 20).unwrap())
        })
        .unwrap();
    shapes.remove(index);
    let layout = single_cell_layout("split", shapes);
    let report = run(&layout, &inverter_netlist(), &inverter_deck()).unwrap();
    assert!(!report.matched);
    assert!(
        kinds(&report).contains(&MismatchKind::NetMismatch),
        "{:?}",
        report.mismatches
    );
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.detail.contains("both correspond to netlist net 'out'")),
        "{:?}",
        report.mismatches
    );
}

#[test]
fn an_extra_diff_shape_is_an_extra_device() {
    let mut shapes = inverter_shapes();
    // Extend the gate over a third diffusion rectangle.
    shapes[0] = shape(POLY, 0, 50, -20, 60, 530);
    shapes.push(shape(DIFF, 0, 0, 400, 120, 500));
    let layout = single_cell_layout("extra", shapes);
    let report = run(&layout, &inverter_netlist(), &inverter_deck()).unwrap();
    assert!(!report.matched);
    assert_eq!(report.extracted_devices, 3);
    assert_eq!(report.expected_devices, 2);
    assert_eq!(
        kinds(&report)
            .iter()
            .filter(|kind| **kind == MismatchKind::ExtraDevice)
            .count(),
        1,
        "{:?}",
        report.mismatches
    );
}

#[test]
fn a_changed_gate_overlap_is_a_width_mismatch() {
    let mut shapes = inverter_shapes();
    // Shrink the PMOS diffusion so the gate overlap width is 90, not 100.
    shapes[2] = shape(DIFF, 0, 0, 200, 120, 290);
    let layout = single_cell_layout("narrow", shapes);
    let report = run(&layout, &inverter_netlist(), &inverter_deck()).unwrap();
    assert!(!report.matched, "{report:?}");
    assert_eq!(report.matched_devices, 1, "{report:?}");
    let mismatch = report
        .mismatches
        .iter()
        .find(|m| m.kind == MismatchKind::ParameterMismatch)
        .expect("width mismatch");
    assert!(mismatch.detail.contains("W/L"), "{}", mismatch.detail);
}

#[test]
fn a_mislabelled_net_is_diagnosed() {
    let layout = single_cell_layout("mislabel", inverter_shapes());
    let deck = deck_with(&[
        ("in", LABEL_IN),
        ("wrong", LABEL_OUT),
        ("vdd", LABEL_VDD),
        ("vss", LABEL_VSS),
    ]);
    let report = run(&layout, &inverter_netlist(), &deck).unwrap();
    assert!(!report.matched);
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.kind == MismatchKind::NetMismatch
                && m.detail
                    .contains("'wrong' corresponds to netlist net 'out'")),
        "{:?}",
        report.mismatches
    );
}

#[test]
fn devices_inside_a_rotated_instance_are_extracted() {
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "MOS".to_string(),
        shapes: vec![
            shape(POLY, 0, 50, -20, 60, 130),
            shape(DIFF, 0, 0, 0, 120, 100),
            shape(VIA, 0, 10, 10, 20, 20),
            shape(VIA, 0, 100, 10, 110, 20),
            shape(VIA, 0, 50, 110, 60, 120),
            shape(METAL, 0, 0, 0, 20, 30),
            shape(METAL, 0, 95, 0, 115, 30),
            shape(METAL, 0, 45, 105, 65, 125),
            shape(LABEL_D, 0, 5, 5, 15, 15),
            shape(LABEL_S, 0, 100, 5, 110, 15),
            shape(LABEL_G, 0, 50, 110, 60, 120),
        ],
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: Vec::new(),
        instances: vec![Instance {
            name: "rotated".to_string(),
            cell: "MOS".to_string(),
            origin: (1000, -500),
            transform: Transform::R90,
        }],
    };
    let mut cells = BTreeMap::new();
    cells.insert("MOS".to_string(), leaf);
    cells.insert("TOP".to_string(), top);
    let layout = Layout {
        name: "hier".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    };
    let netlist = SpiceParser::parse(
        "ICStudio one transistor\n.subckt one d g s\nM1 d g s s nmos w=100n l=10n\n.ends one\n",
    )
    .unwrap();
    let deck = deck_with(&[("d", LABEL_D), ("g", LABEL_G), ("s", LABEL_S)]);
    let report = run(&layout, &netlist, &deck).unwrap();
    assert!(report.matched, "{report:?}");
    assert_eq!(report.extracted_devices, 1);
    assert_eq!(report.net_correspondence.len(), 3);
}

#[test]
fn a_short_between_two_labels_is_a_conflict() {
    // Two labelled metal shapes joined by one metal shape: both labels land
    // on the same net.
    let layout = single_cell_layout(
        "short",
        vec![
            shape(METAL, 0, 0, 0, 100, 20),
            shape(LABEL_IN, 0, 5, 5, 15, 15),
            shape(LABEL_OUT, 0, 80, 5, 90, 15),
        ],
    );
    let netlist =
        SpiceParser::parse("ICStudio short\n.subckt short a b\nR1 a b 1k\n.ends short\n").unwrap();
    let deck = deck_with(&[("a", LABEL_IN), ("b", LABEL_OUT)]);
    let report = run(&layout, &netlist, &deck).unwrap();
    assert!(!report.matched);
    assert!(
        kinds(&report).contains(&MismatchKind::LabelConflict),
        "{:?}",
        report.mismatches
    );
}

const RES: u16 = 20;
const CAP: u16 = 21;
const LABEL_A: u16 = 14;
const LABEL_B: u16 = 15;
const LABEL_C: u16 = 16;

/// Two-terminal deck: 100 ohms/square resistors, 1000 fF/um2 capacitors.
fn rc_deck() -> RuleDeck {
    RuleDeck::compile(&format!(
        "ICSTUDIO_LVS\t1\n\
conductor\tMETAL\t{METAL}\t0\n\
gate\tPOLY\t{POLY}\t0\n\
resistor\tRPOLY\t{RES}\t0\t100\n\
capacitor\tCMIM\t{CAP}\t0\t1000\n\
label\ta\t{LABEL_A}\t0\nlabel\tb\t{LABEL_B}\t0\nlabel\tc\t{LABEL_C}\t0\n"
    ))
    .unwrap()
}

/// A horizontal resistor body of 10 x 1 um (100 ohms/square -> 1 kOhm) with a
/// metal end conductor and a label on each side.
fn resistor_shapes(left: u16, right: u16) -> Vec<LayoutShape> {
    vec![
        shape(RES, 0, 1000, 0, 11000, 1000),
        shape(METAL, 0, 0, 0, 1000, 1000),
        shape(METAL, 0, 11000, 0, 12000, 1000),
        shape(left, 0, 100, 100, 200, 200),
        shape(right, 0, 11100, 100, 11200, 200),
    ]
}

fn resistor_netlist() -> Netlist {
    SpiceParser::parse("ICStudio resistor\n.subckt top a b\nR1 a b 1k\n.ends top\n").unwrap()
}

/// The value of the single extracted two-terminal device.
fn single_device_value(layout: &Layout, deck: &RuleDeck) -> f64 {
    let extraction = icstudio_lvs::extract(layout, deck).unwrap();
    assert_eq!(extraction.devices.len(), 1, "{:?}", extraction.devices);
    extraction.devices[0]
        .value
        .expect("two-terminal device value")
}

#[test]
fn a_resistor_layout_matches_the_netlist_resistor() {
    let layout = single_cell_layout("res", resistor_shapes(LABEL_A, LABEL_B));
    assert!((single_device_value(&layout, &rc_deck()) - 1000.0).abs() < 1e-9);
    let report = run(&layout, &resistor_netlist(), &rc_deck()).unwrap();
    assert!(report.matched, "{report:?}");
    assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
    assert_eq!(report.extracted_devices, 1);
    assert_eq!(report.expected_devices, 1);
    assert_eq!(report.matched_devices, 1);
    assert_eq!(
        report.device_correspondence.get("R0").map(String::as_str),
        Some("R1")
    );
}

#[test]
fn a_capacitor_layout_matches_the_netlist_capacitor() {
    // Metal and poly plates overlap over 5 x 10 um under the marker:
    // 1000 fF/um2 * 50 um2 = 50 pF.
    let layout = single_cell_layout(
        "cap",
        vec![
            shape(METAL, 0, 0, 0, 10000, 10000),
            shape(POLY, 0, 5000, 0, 15000, 10000),
            shape(CAP, 0, 5000, 0, 10000, 10000),
            shape(LABEL_A, 0, 100, 100, 200, 200),
            shape(LABEL_B, 0, 14000, 100, 14100, 200),
        ],
    );
    let netlist =
        SpiceParser::parse("ICStudio capacitor\n.subckt top a b\nC1 a b 50p\n.ends top\n").unwrap();
    assert!((single_device_value(&layout, &rc_deck()) - 5e-11).abs() < 1e-20);
    let report = run(&layout, &netlist, &rc_deck()).unwrap();
    assert!(report.matched, "{report:?}");
    assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
    assert_eq!(report.extracted_devices, 1);
    assert_eq!(report.matched_devices, 1);
    assert_eq!(
        report.device_correspondence.get("C0").map(String::as_str),
        Some("C1")
    );
}

#[test]
fn a_doubled_resistor_value_is_a_parameter_mismatch() {
    let mut shapes = resistor_shapes(LABEL_A, LABEL_B);
    // Double the body length to 20 um: 2 kOhm against the 1 kOhm netlist.
    shapes[0] = shape(RES, 0, 1000, 0, 21000, 1000);
    shapes[2] = shape(METAL, 0, 21000, 0, 22000, 1000);
    shapes[4] = shape(LABEL_B, 0, 21100, 100, 21200, 200);
    let layout = single_cell_layout("double", shapes);
    let report = run(&layout, &resistor_netlist(), &rc_deck()).unwrap();
    assert!(!report.matched);
    assert_eq!(report.matched_devices, 0, "{report:?}");
    let mismatch = report
        .mismatches
        .iter()
        .find(|m| m.kind == MismatchKind::ParameterMismatch)
        .expect("value mismatch");
    assert!(mismatch.detail.contains("value"), "{}", mismatch.detail);
}

#[test]
fn a_partial_gate_that_does_not_cut_diffusion_extracts_no_mosfet() {
    // Gate (50..60, 0..50) crosses only the lower half of the diffusion
    // (0..120, 0..100): the diffusion reconnects around the gate end, so
    // both routed sides land on one net (drain == source). Such a shape
    // is not a MOSFET and must extract no device.
    let layout = single_cell_layout(
        "partial_gate",
        vec![
            shape(POLY, 0, 50, 0, 60, 50),
            shape(DIFF, 0, 0, 0, 120, 100),
        ],
    );
    let extraction = extract(&layout, &inverter_deck()).unwrap();
    assert!(
        extraction.devices.is_empty(),
        "drain == source must not seed a MOSFET: {:?}",
        extraction.devices
    );
}

#[test]
fn a_missing_resistor_is_diagnosed() {
    let layout = single_cell_layout("missing", resistor_shapes(LABEL_A, LABEL_B));
    let netlist =
        SpiceParser::parse("ICStudio missing\n.subckt top a b\nR1 a b 1k\nR2 a b 1k\n.ends top\n")
            .unwrap();
    let report = run(&layout, &netlist, &rc_deck()).unwrap();
    assert!(!report.matched);
    assert_eq!(report.extracted_devices, 1);
    assert_eq!(report.expected_devices, 2);
    assert_eq!(
        kinds(&report)
            .iter()
            .filter(|kind| **kind == MismatchKind::MissingDevice)
            .count(),
        1,
        "{:?}",
        report.mismatches
    );
}

const PDIFF: u16 = 30;
const NDIFF: u16 = 31;

/// Diode deck: metal/contact plus p-type and n-type diffusion, labels a/b.
fn diode_deck() -> RuleDeck {
    RuleDeck::compile(&format!(
        "ICSTUDIO_LVS\t1\n\
         conductor\tMETAL\t{METAL}\t0\n\
         contact\tVIA\t{VIA}\t0\n\
         pdiffusion\tPDIFF\t{PDIFF}\t0\n\
         ndiffusion\tNDIFF\t{NDIFF}\t0\n\
         label\ta\t{LABEL_A}\t0\nlabel\tb\t{LABEL_B}\t0\n"
    ))
    .unwrap()
}

/// P-diffusion (0..2000) overlapping n-diffusion (1000..3000) over
/// 1000..2000: the p-exclusive region 0..1000 is contacted/labelled `a`,
/// the n-exclusive region 2000..3000 is contacted/labelled `b`.
fn diode_shapes() -> Vec<LayoutShape> {
    vec![
        shape(PDIFF, 0, 0, 0, 2000, 1000),
        shape(NDIFF, 0, 1000, 0, 3000, 1000),
        shape(VIA, 0, 400, 400, 600, 600),
        shape(VIA, 0, 2400, 400, 2600, 600),
        shape(METAL, 0, 0, 0, 1000, 1000),
        shape(METAL, 0, 2000, 0, 3000, 1000),
        shape(LABEL_A, 0, 100, 100, 200, 200),
        shape(LABEL_B, 0, 2800, 100, 2900, 200),
    ]
}

fn diode_netlist(card: &str) -> Netlist {
    SpiceParser::parse(&format!(
        "ICStudio diode\n.subckt top a b\n{card}\n.ends top\n"
    ))
    .unwrap()
}

/// The single extracted diode, with anode/cathode net names.
fn single_extracted_diode(layout: &Layout) -> (String, String) {
    let extraction = extract(layout, &diode_deck()).unwrap();
    assert_eq!(extraction.devices.len(), 1, "{:?}", extraction.devices);
    let device = &extraction.devices[0];
    assert_eq!(device.kind.canonical_name(), "diode");
    assert_eq!(device.id, "D0");
    let name = |role| {
        extraction.nets[device.terminal(role).expect("diode terminal")]
            .name
            .clone()
    };
    (name(TerminalRole::Anode), name(TerminalRole::Cathode))
}

#[test]
fn a_diode_layout_extracts_anode_from_p_material_and_matches() {
    let layout = single_cell_layout("diode", diode_shapes());
    // Anode is the p-side net `a`, cathode the n-side net `b`, by material.
    assert_eq!(
        single_extracted_diode(&layout),
        ("a".to_string(), "b".to_string())
    );
    // `area=2` is present on purpose: it is a dimensionless scaler, not an
    // SI area, so it is not compared (see the `netlist` module policy).
    let report = run(&layout, &diode_netlist("D1 a b dmod area=2"), &diode_deck()).unwrap();
    assert!(report.matched, "{report:?}");
    assert!(report.mismatches.is_empty(), "{:?}", report.mismatches);
    assert_eq!(report.extracted_devices, 1);
    assert_eq!(report.expected_devices, 1);
    assert_eq!(report.matched_devices, 1);
    assert_eq!(
        report.device_correspondence.get("D0").map(String::as_str),
        Some("D1")
    );
}

#[test]
fn a_reversed_netlist_diode_fails_named_not_a_pass() {
    // Key gate: the ordered-only alignment must not pass a reversed diode
    // (the symmetric R/C alignment would). Both ends cross their anchors,
    // so the crossed pairing scores below leaving the devices unpaired:
    // the named diagnosis is therefore `extra_device` D0 plus
    // `missing_device` D1 (both JSON payloads name the diode terminals),
    // never a silent pass.
    let layout = single_cell_layout("diode_rev", diode_shapes());
    let report = run(&layout, &diode_netlist("D1 b a dmod"), &diode_deck()).unwrap();
    assert!(!report.matched, "{report:?}");
    assert_eq!(report.extracted_devices, 1, "{report:?}");
    assert_eq!(report.expected_devices, 1, "{report:?}");
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.kind == MismatchKind::ExtraDevice
                && m.detail.contains("extracted device 'D0'")),
        "{:?}",
        report.mismatches
    );
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.kind == MismatchKind::MissingDevice
                && m.detail.contains("netlist device 'D1'")),
        "{:?}",
        report.mismatches
    );
}

#[test]
fn a_diode_inside_a_180_rotated_instance_keeps_material_polarity() {
    // After R180 the p-material sits on the high-coordinate side; a
    // coordinate-based assignment would flip anode/cathode, material must not.
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "DIODE".to_string(),
        shapes: diode_shapes(),
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: Vec::new(),
        instances: vec![Instance {
            name: "rotated".to_string(),
            cell: "DIODE".to_string(),
            origin: (10000, 1000),
            transform: Transform::R180,
        }],
    };
    let mut cells = BTreeMap::new();
    cells.insert("DIODE".to_string(), leaf);
    cells.insert("TOP".to_string(), top);
    let layout = Layout {
        name: "diode_hier".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    };
    assert_eq!(
        single_extracted_diode(&layout),
        ("a".to_string(), "b".to_string())
    );
    let report = run(&layout, &diode_netlist("D1 a b dmod"), &diode_deck()).unwrap();
    assert!(report.matched, "{report:?}");
}

#[test]
fn a_junction_without_an_exclusive_net_on_a_side_is_not_recognised() {
    // P-diffusion (0..1000) lies wholly inside n-diffusion (0..3000): the
    // p side has no exclusive region, so no diode is extracted (never a
    // coordinate guess), and the netlist diode reports `missing_device`.
    let layout = single_cell_layout(
        "diode_no_exclusive",
        vec![
            shape(PDIFF, 0, 0, 0, 1000, 1000),
            shape(NDIFF, 0, 0, 0, 3000, 1000),
            shape(VIA, 0, 400, 400, 600, 600),
            shape(VIA, 0, 2400, 400, 2600, 600),
            shape(METAL, 0, 0, 0, 1000, 1000),
            shape(METAL, 0, 2000, 0, 3000, 1000),
            shape(LABEL_A, 0, 100, 100, 200, 200),
            shape(LABEL_B, 0, 2800, 100, 2900, 200),
        ],
    );
    let extraction = extract(&layout, &diode_deck()).unwrap();
    assert!(
        extraction.devices.is_empty(),
        "no diode without a p-exclusive net: {:?}",
        extraction.devices
    );
    let report = run(&layout, &diode_netlist("D1 a b dmod"), &diode_deck()).unwrap();
    assert!(!report.matched, "{report:?}");
    assert_eq!(report.extracted_devices, 0, "{report:?}");
    assert_eq!(report.expected_devices, 1, "{report:?}");
    assert_eq!(
        kinds(&report)
            .iter()
            .filter(|kind| **kind == MismatchKind::MissingDevice)
            .count(),
        1,
        "{:?}",
        report.mismatches
    );
}

#[test]
fn a_diode_is_recognised_per_junction_despite_a_second_junction_remainder() {
    // F7: one p shape (0..5000) is cut by two n shapes into three
    // exclusive pieces A (0..1000), B (2000..3000), C (4000..5000).
    // A and B are bridged onto net a; C is on another net. Junction 1
    // (1000..2000) participates in pieces A and B only, so it is a valid
    // diode (a over the first n shape's top strip, net b) even though
    // the whole p shape's remainder also includes C. Junction 2
    // (3000..4000) touches B (net a) and C (other net): still ambiguous,
    // still vetoed. Exactly one diode must be extracted.
    let layout = single_cell_layout(
        "diode_two_junctions",
        vec![
            shape(PDIFF, 0, 0, 0, 5000, 1000),
            shape(NDIFF, 0, 1000, 0, 2000, 2000),
            shape(NDIFF, 0, 3000, 0, 4000, 2000),
            // Anode vias on pieces A and B, bridged by a high metal rail.
            shape(VIA, 0, 400, 400, 600, 2600),
            shape(VIA, 0, 2400, 400, 2600, 2600),
            shape(METAL, 0, 0, 2500, 3000, 2600),
            shape(LABEL_A, 0, 100, 2510, 200, 2590),
            // First cathode: n top strip via a low metal shape labelled b.
            shape(VIA, 0, 1400, 400, 1600, 1600),
            shape(METAL, 0, 1000, 1500, 2000, 1600),
            shape(LABEL_B, 0, 1100, 1510, 1200, 1590),
            // Piece C on its own net.
            shape(VIA, 0, 4400, 400, 4600, 1600),
            shape(METAL, 0, 4000, 1500, 4900, 1600),
            // Second cathode: second n top strip on its own net.
            shape(VIA, 0, 3400, 400, 3600, 1300),
            shape(METAL, 0, 3000, 1200, 3900, 1300),
        ],
    );
    assert_eq!(
        single_extracted_diode(&layout),
        ("a".to_string(), "b".to_string())
    );
}

#[test]
fn a_resistor_inside_a_rotated_instance_is_extracted() {
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "RES".to_string(),
        shapes: resistor_shapes(LABEL_A, LABEL_B),
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: Vec::new(),
        instances: vec![Instance {
            name: "rotated".to_string(),
            cell: "RES".to_string(),
            origin: (5000, -3000),
            transform: Transform::R90,
        }],
    };
    let mut cells = BTreeMap::new();
    cells.insert("RES".to_string(), leaf);
    cells.insert("TOP".to_string(), top);
    let layout = Layout {
        name: "hier".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    };
    let report = run(&layout, &resistor_netlist(), &rc_deck()).unwrap();
    assert!(report.matched, "{report:?}");
    assert_eq!(report.extracted_devices, 1);
    assert_eq!(report.net_correspondence.len(), 2);
}

#[test]
fn a_resistor_shorting_both_ends_on_one_net_extracts_no_resistor() {
    // F1/F3 audit repro: both resistor ends land on one metal net
    // (labelled a, the left/right end metals joined by a rail). Netlist
    // R1 a b has b internal, never a port. Extraction must produce no
    // resistor (plus == minus), so the report is a named missing_device
    // for R1 rather than a silent pass.
    let layout = single_cell_layout(
        "resistor_short",
        vec![
            shape(RES, 0, 1000, 0, 11000, 1000),
            shape(METAL, 0, 0, 0, 1000, 3000),
            shape(METAL, 0, 11000, 0, 12000, 3000),
            shape(METAL, 0, 0, 2000, 12000, 3000),
            shape(LABEL_A, 0, 100, 2100, 200, 2200),
        ],
    );
    let extraction = extract(&layout, &rc_deck()).unwrap();
    assert!(
        extraction.devices.is_empty(),
        "plus == minus must not seed a resistor: {:?}",
        extraction.devices
    );
    let netlist =
        SpiceParser::parse("ICStudio shorted\n.subckt top a\nR1 a b 1k\n.ends top\n").unwrap();
    let report = run(&layout, &netlist, &rc_deck()).unwrap();
    assert!(!report.matched, "{report:?}");
    assert_eq!(report.extracted_devices, 0, "{report:?}");
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.kind == MismatchKind::MissingDevice
                && m.detail.contains("netlist device 'R1'")),
        "{:?}",
        report.mismatches
    );
}

#[test]
fn a_wrong_resistor_terminal_is_diagnosed() {
    let layout = single_cell_layout("wrong_end", resistor_shapes(LABEL_A, LABEL_C));
    let netlist =
        SpiceParser::parse("ICStudio wrong end\n.subckt top a b c\nR1 a b 1k\n.ends top\n")
            .unwrap();
    let report = run(&layout, &netlist, &rc_deck()).unwrap();
    assert!(!report.matched);
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.kind == MismatchKind::NetMismatch
                && m.detail
                    .contains("anchored to 'c' but the devices pair it with 'b'")),
        "{:?}",
        report.mismatches
    );
}

/// Runs the inverter layout against a netlist whose MOSFET cards were edited.
fn inverter_report_with(cards: &str) -> LvsReport {
    let netlist = SpiceParser::parse(cards).unwrap();
    let layout = single_cell_layout("inv_layout", inverter_shapes());
    run(&layout, &netlist, &inverter_deck()).unwrap()
}

#[test]
fn an_unparseable_width_is_a_parameter_mismatch_not_a_silent_pass() {
    // Before the fix a `None` width compared as "in tolerance" (issue #19).
    let report = inverter_report_with(&INVERTER_SPICE.replace("w=100n", "w=wide"));
    assert!(!report.matched, "{report:?}");
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.kind == MismatchKind::ParameterMismatch && m.detail.contains("unparseable")),
        "{:?}",
        report.mismatches
    );
}

#[test]
fn a_width_with_a_unit_suffix_is_compared_not_skipped() {
    // `2um` is 2e-6 m; the extracted 100 nm device must not match it.
    let report = inverter_report_with(&INVERTER_SPICE.replace("w=100n", "w=2um"));
    assert!(!report.matched, "{report:?}");
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.kind == MismatchKind::ParameterMismatch),
        "{:?}",
        report.mismatches
    );
}

#[test]
fn a_missing_width_is_not_a_mismatch() {
    // The netlist simply omits W: there is nothing to compare, so the device
    // matches. A warnings channel for this is still missing from the report.
    let report = inverter_report_with(&INVERTER_SPICE.replace(" w=100n", ""));
    assert!(report.matched, "{report:?}");
    assert!(
        !report
            .mismatches
            .iter()
            .any(|m| m.kind == MismatchKind::ParameterMismatch),
        "{:?}",
        report.mismatches
    );
}
