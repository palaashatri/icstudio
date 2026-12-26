//! Comparing against a foundry-style netlist: dimensions in micrometres,
//! `m=` parallel transistors, and net names from GDSII text labels.

use std::collections::BTreeMap;

use icstudio_lvs::{LvsReport, RuleDeck, run_scaled};
use icstudio_netlist::parse_cdl;
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutLabel, LayoutShape, Rect};

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn label(text: &str, x: i64, y: i64) -> LayoutLabel {
    LayoutLabel {
        layer: 10,
        texttype: 5,
        position: (x, y),
        text: text.to_string(),
    }
}

/// Two parallel fingers of one transistor: drain in the middle, sources
/// outside, gates joined. 1 nm database unit, W = 100, L = 10.
fn layout(labels: Vec<LayoutLabel>) -> Layout {
    let shapes = vec![
        shape(13, 0, 0, 110, 100),
        shape(12, 30, -20, 40, 140),
        shape(12, 70, -20, 80, 140),
        shape(12, 30, 130, 80, 140),
        shape(11, 10, 10, 20, 20),
        shape(11, 50, 10, 60, 20),
        shape(11, 90, 10, 100, 20),
        shape(11, 50, 130, 60, 140),
        // Source strap below, drain up, gate stub.
        shape(10, 10, -40, 20, 20),
        shape(10, 90, -40, 100, 20),
        shape(10, 10, -40, 100, -30),
        shape(10, 50, 10, 60, 60),
        shape(10, 45, 125, 65, 160),
    ];
    let cell = LayoutCell {
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
        labels,
    };
    Layout {
        name: "pair".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), cell)]),
    }
}

fn named() -> Vec<LayoutLabel> {
    vec![
        label("Y", 55, 50),
        label("A", 55, 150),
        label("VGND", 50, -35),
    ]
}

const DECK: &str = "ICSTUDIO_LVS\t1\nconductor\tli\t10\t0\ncontact\tvia\t11\t0\n\
gate\tpoly\t12\t0\ndiff\tdiff\t13\t0\ntext\tli\t10\t5\n";

fn check(cards: &str, labels: Vec<LayoutLabel>) -> LvsReport {
    let netlist = parse_cdl(&format!(".SUBCKT top A Y VGND\n{cards}.ENDS top\n")).unwrap();
    run_scaled(
        &layout(labels),
        &netlist,
        &RuleDeck::compile(DECK).unwrap(),
        1e-6,
    )
    .unwrap()
}

#[test]
fn parallel_fingers_match_a_multiplied_transistor() {
    let report = check("MM1 Y A VGND VGND nfet m=2 w=0.1 l=0.01\n", named());
    assert!(report.matched, "{report:?}");
    assert_eq!(report.expected_devices, 2);
    for name in ["A", "Y", "VGND"] {
        assert_eq!(report.net_correspondence[name], name);
    }
}

#[test]
fn a_port_that_only_biases_bodies_needs_no_layout_net() {
    let netlist = parse_cdl(
        ".SUBCKT top A Y VGND VNB\n*.PININFO A:I Y:O VGND:I VNB:I\n\
         MM1 Y A VGND VNB nfet m=2 w=0.1 l=0.01\n.ENDS top\n",
    )
    .unwrap();
    let deck = RuleDeck::compile(DECK).unwrap();
    let report = run_scaled(&layout(named()), &netlist, &deck, 1e-6).unwrap();
    assert!(report.matched, "{report:?}");

    // A port nothing connects to is still a missing net.
    let netlist =
        parse_cdl(".SUBCKT top A Y VGND NC\nMM1 Y A VGND VGND nfet m=2 w=0.1 l=0.01\n.ENDS top\n")
            .unwrap();
    let report = run_scaled(&layout(named()), &netlist, &deck, 1e-6).unwrap();
    assert!(!report.matched);
}

#[test]
fn a_gate_moved_to_another_labelled_net_fails() {
    // The label on the gate's net outvotes nothing: the one transistor wired
    // elsewhere must still be reported.
    let netlist = parse_cdl(
        ".SUBCKT top A Y VGND\n\
         MM1 Y A VGND VGND nfet w=0.1 l=0.01\n\
         MM2 Y VGND VGND VGND nfet w=0.1 l=0.01\n.ENDS top\n",
    )
    .unwrap();
    let deck = RuleDeck::compile(DECK).unwrap();
    let report = run_scaled(&layout(named()), &netlist, &deck, 1e-6).unwrap();
    assert!(!report.matched, "{report:?}");
}

#[test]
fn a_wrong_finger_count_or_width_fails() {
    for card in [
        "MM1 Y A VGND VGND nfet w=0.1 l=0.01\n",
        "MM1 Y A VGND VGND nfet m=2 w=0.2 l=0.01\n",
    ] {
        assert!(!check(card, named()).matched, "{card}");
    }
}

#[test]
fn text_labels_name_nets_so_swapped_pins_fail() {
    let swapped = vec![
        label("A", 55, 50),
        label("Y", 55, 150),
        label("VGND", 50, -35),
    ];
    let report = check("MM1 Y A VGND VGND nfet m=2 w=0.1 l=0.01\n", swapped);
    assert!(!report.matched);
}

#[test]
fn a_text_label_over_nothing_is_reported() {
    let mut labels = named();
    labels.push(label("Q", 900, 900));
    let report = check("MM1 Y A VGND VGND nfet m=2 w=0.1 l=0.01\n", labels);
    assert!(!report.matched);
    assert!(
        report
            .mismatches
            .iter()
            .any(|mismatch| mismatch.detail.contains("'Q'")),
        "{report:?}"
    );
}

#[test]
fn text_must_name_an_earlier_conductor() {
    let error = RuleDeck::compile("ICSTUDIO_LVS\t1\ntext\tli\t10\t5\n").unwrap_err();
    assert!(error.0.contains("not an earlier conductor"), "{}", error.0);
}

#[test]
fn a_bad_multiplier_is_an_error() {
    let netlist = parse_cdl(".SUBCKT t a\nMM1 a a a a nfet m=0 w=1 l=1\n.ENDS t\n").unwrap();
    let error = run_scaled(
        &layout(Vec::new()),
        &netlist,
        &RuleDeck::compile(DECK).unwrap(),
        1e-6,
    )
    .unwrap_err();
    assert!(error.0.contains("m=0"), "{}", error.0);
}

#[test]
fn a_hierarchical_netlist_is_flattened_and_unknown_blocks_are_refused() {
    let deck = RuleDeck::compile(DECK).unwrap();
    let netlist = parse_cdl(
        ".SUBCKT TOP A Y VGND\nXa Y A VGND / finger\nXb Y A VGND / finger\n.ENDS TOP\n\
         .SUBCKT finger d g s\nMM1 d g s s nfet w=0.1 l=0.01\n.ENDS finger\n",
    )
    .unwrap();
    let report = run_scaled(&layout(named()), &netlist, &deck, 1e-6).unwrap();
    assert!(report.matched, "{report:?}");
    assert_eq!(report.expected_devices, 2);

    // A block with no definition must not be skipped.
    let netlist = parse_cdl(
        ".SUBCKT top A Y VGND\nMM1 Y A VGND VGND nfet m=2 w=0.1 l=0.01\n\
         XI Y A VGND / missing\n.ENDS top\n",
    )
    .unwrap();
    let error = run_scaled(&layout(named()), &netlist, &deck, 1e-6).unwrap_err();
    assert!(error.0.contains("unknown subcircuit 'missing'"), "{error}");
}

#[test]
fn whole_decimal_multiplicity_is_accepted_and_overflowing_scale_refused() {
    let deck = RuleDeck::compile(DECK).unwrap();
    let netlist =
        parse_cdl(".SUBCKT top A Y VGND\nMM1 Y A VGND VGND nfet m=2.0 w=0.1 l=0.01\n.ENDS top\n")
            .unwrap();
    let report = run_scaled(&layout(named()), &netlist, &deck, 1e-6).unwrap();
    assert!(report.matched, "{report:?}");
    let error = run_scaled(&layout(named()), &netlist, &deck, f64::INFINITY).unwrap_err();
    assert!(error.0.contains("not positive"), "{error}");
    let big =
        parse_cdl(".SUBCKT top A Y VGND\nMM1 Y A VGND VGND nfet w=20 l=20\n.ENDS top\n").unwrap();
    let error = run_scaled(&layout(named()), &big, &deck, 1e308).unwrap_err();
    assert!(error.0.contains("not finite"), "{error}");
}
