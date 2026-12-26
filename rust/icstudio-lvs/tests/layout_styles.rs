//! Geometry and connectivity found in real standard cells.

use std::collections::BTreeMap;

use icstudio_lvs::{LvsReport, RuleDeck, run_scaled};
use icstudio_netlist::parse_cdl;
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutLabel, LayoutShape, Rect};

const LI: u16 = 10;
const VIA: u16 = 11;
const POLY: u16 = 12;
const DIFF: u16 = 13;
const MET: u16 = 14;

const DECK: &str = "ICSTUDIO_LVS\t1\nconductor\tli\t10\t0\ngate\tpoly\t12\t0\n\
diff\tdiff\t13\t0\ncontact\tvia\t11\t0\ntext\tli\t10\t5\n";

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn label(layer: u16, text: &str, x: i64, y: i64) -> LayoutLabel {
    LayoutLabel {
        layer,
        texttype: 5,
        position: (x, y),
        text: text.to_string(),
    }
}

/// A conductor pad with its contact, ten units square.
fn pad(x: i64, y: i64) -> [LayoutShape; 2] {
    [
        shape(LI, x, y, x + 10, y + 10),
        shape(VIA, x, y, x + 10, y + 10),
    ]
}

fn check(
    deck: &str,
    shapes: Vec<LayoutShape>,
    labels: Vec<LayoutLabel>,
    subcircuit: &str,
) -> LvsReport {
    let cell = LayoutCell {
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
        labels,
    };
    let layout = Layout {
        name: "cell".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), cell)]),
    };
    let netlist = parse_cdl(subcircuit).unwrap();
    run_scaled(&layout, &netlist, &RuleDeck::compile(deck).unwrap(), 1e-6).unwrap()
}

#[test]
fn a_decoupling_transistor_with_tied_source_and_drain_is_extracted() {
    let mut shapes = vec![
        shape(DIFF, 0, 0, 70, 100),
        shape(POLY, 30, -20, 40, 150),
        shape(LI, 10, -30, 20, 20),
        shape(LI, 50, -30, 60, 20),
        shape(LI, 10, -30, 60, -20),
    ];
    shapes.extend([shape(VIA, 10, 10, 20, 20), shape(VIA, 50, 10, 60, 20)]);
    shapes.extend(pad(30, 130));
    let report = check(
        DECK,
        shapes,
        vec![label(LI, "V", 15, -25), label(LI, "G", 35, 135)],
        ".SUBCKT top V G\nMM1 V G V V nfet w=0.1 l=0.01\n.ENDS top\n",
    );
    assert!(report.matched, "{report:?}");
    assert_eq!(report.extracted_devices, 1);
}

/// One transistor: source pad left, drain pad right, gate pad above.
fn one_transistor(gate: Vec<LayoutShape>, diff: Vec<LayoutShape>, right: i64) -> LvsReport {
    let mut shapes = gate;
    shapes.extend(diff);
    shapes.extend(pad(0, 0));
    shapes.extend(pad(right, 0));
    shapes.extend(pad(30, 130));
    check(
        DECK,
        shapes,
        vec![
            label(LI, "S", 5, 5),
            label(LI, "D", right + 5, 5),
            label(LI, "G", 35, 135),
        ],
        &format!(
            ".SUBCKT top S D G\nMM1 D G S S nfet w={} l={}\n.ENDS top\n",
            if right == 190 { "0.02" } else { "0.1" },
            if right == 190 { "0.1" } else { "0.01" },
        ),
    )
}

#[test]
fn a_transistor_longer_than_it_is_wide_conducts_along_its_length() {
    let gate = vec![shape(POLY, 50, -10, 150, 30), shape(POLY, 30, 30, 60, 140)];
    let report = one_transistor(gate, vec![shape(DIFF, 0, 0, 200, 20)], 190);
    assert!(report.matched, "{report:?}");
}

#[test]
fn a_gate_and_diffusion_drawn_in_several_shapes_make_one_transistor() {
    let gate = vec![shape(POLY, 30, -10, 40, 60), shape(POLY, 30, 50, 40, 140)];
    let diff = vec![shape(DIFF, 0, 0, 70, 50), shape(DIFF, 0, 50, 70, 100)];
    let report = one_transistor(gate, diff, 60);
    assert!(report.matched, "{report:?}");
    assert_eq!(report.extracted_devices, 1);
}

/// Two series transistors, each drawn twice as its own stack, so the node
/// between gate A and gate B exists once per stack.
fn split_stacks(netlist: &str) -> LvsReport {
    let mut shapes = vec![
        // Gate straps: A above, B below.
        shape(POLY, 30, 130, 240, 140),
        shape(POLY, 70, -40, 280, -30),
    ];
    for x in [0, 200] {
        shapes.extend([
            shape(DIFF, x, 0, x + 110, 100),
            shape(POLY, x + 30, -10, x + 40, 140),
            shape(POLY, x + 70, -40, x + 80, 110),
            shape(VIA, x + 10, 10, x + 20, 20),
            shape(VIA, x + 90, 10, x + 100, 20),
            shape(LI, x + 10, 10, x + 20, 70),
            shape(LI, x + 90, -25, x + 100, 20),
        ]);
    }
    shapes.extend([shape(LI, 10, 60, 220, 70), shape(LI, 90, -25, 300, -20)]);
    shapes.extend(pad(50, 130));
    shapes.extend(pad(120, -40));
    check(
        DECK,
        shapes,
        vec![
            label(LI, "Y", 15, 65),
            label(LI, "VGND", 95, -22),
            label(LI, "A", 55, 135),
            label(LI, "B", 125, -35),
        ],
        netlist,
    )
}

#[test]
fn split_series_stacks_match_one_shared_internal_node() {
    let report = split_stacks(
        ".SUBCKT top A B Y VGND\n\
         MM1 Y A n VGND nfet m=2 w=0.1 l=0.01\n\
         MM2 n B VGND VGND nfet m=2 w=0.1 l=0.01\n.ENDS top\n",
    );
    assert!(report.matched, "{report:?}");

    // The other series order is another circuit.
    let report = split_stacks(
        ".SUBCKT top A B Y VGND\n\
         MM1 Y B n VGND nfet m=2 w=0.1 l=0.01\n\
         MM2 n A VGND VGND nfet m=2 w=0.1 l=0.01\n.ENDS top\n",
    );
    assert!(!report.matched, "{report:?}");
}

#[test]
fn a_contact_joins_only_the_layers_it_lists() {
    // A wire on another layer passes over a contact.
    let shapes = || {
        let mut shapes = vec![shape(MET, -10, 0, 30, 10)];
        shapes.extend(pad(0, 0));
        shapes
    };
    let labels = || vec![label(LI, "Y", 5, 5), label(MET, "Z", -5, 5)];
    let empty = ".SUBCKT top Y Z\n.ENDS top\n";
    let layers = "ICSTUDIO_LVS\t1\nconductor\tli\t10\t0\nconductor\tmet\t14\t0\n";
    let texts = "text\tli\t10\t5\ntext\tmet\t14\t5\n";

    let any = format!("{layers}contact\tvia\t11\t0\n{texts}");
    assert!(!check(&any, shapes(), labels(), empty).matched);

    let listed = format!("{layers}contact\tvia\t11\t0\tli\n{texts}");
    let report = check(&listed, shapes(), labels(), empty);
    assert!(report.matched, "{report:?}");

    let unknown = format!("{layers}contact\tvia\t11\t0\tmet9\n");
    let error = RuleDeck::compile(&unknown).unwrap_err();
    assert!(error.to_string().contains("met9"), "{error}");
}
