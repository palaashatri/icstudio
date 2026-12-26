//! Analytic extraction tests: exact resistances and capacitances over the
//! flattened layout model.
//!
//! Every fixture uses a database unit of one micrometre (`1e-6` m), so the
//! square-micrometre conversion factor is exactly `1.0` and the expected
//! values below are exact decimal numbers.

use std::collections::BTreeMap;

use icstudio_pex::{PexRuleDeck, extract};
use icstudio_project::{Geometry, Instance, Layout, LayoutCell, LayoutShape, Rect, Transform};

const METAL1: u16 = 1;
const METAL2: u16 = 2;
const VIA: u16 = 3;
const LABEL: u16 = 10;

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn cell(name: &str, shapes: Vec<LayoutShape>, instances: Vec<Instance>) -> LayoutCell {
    LayoutCell {
        labels: Vec::new(),
        name: name.to_string(),
        shapes,
        instances,
    }
}

fn layout(top: LayoutCell, others: Vec<LayoutCell>) -> Layout {
    let top_name = top.name.clone();
    let mut cells = BTreeMap::new();
    cells.insert(top.name.clone(), top);
    for other in others {
        cells.insert(other.name.clone(), other);
    }
    Layout {
        name: "pex_demo".to_string(),
        dbu_in_meters: 1e-6,
        top: top_name,
        cells,
    }
}

fn simple(shapes: Vec<LayoutShape>) -> Layout {
    layout(cell("TOP", shapes, Vec::new()), Vec::new())
}

fn deck(extra: &str) -> PexRuleDeck {
    let text = format!(
        "ICSTUDIO_PEX\t1\n\
conductor\tM1\t{METAL1}\t0\t0.1\t1.0\n\
conductor\tM2\t{METAL2}\t0\t0.1\t1.0\n\
contact\tVIA\t{VIA}\t0\n\
label\tA\t{LABEL}\t0\n{extra}"
    );
    PexRuleDeck::compile(&text).unwrap()
}

#[test]
fn a_ten_by_one_wire_has_analytic_resistance_and_capacitance() {
    let result = extract(
        &simple(vec![shape(METAL1, 0, 0, 10, 1), shape(LABEL, 0, 0, 1, 1)]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 1);
    let net = &result.nets[0];
    assert_eq!(net.net, "A");
    // R = sheet * L / W = 0.1 * 10 / 1.
    assert_eq!(net.resistance, 1.0);
    // C = area_cap * area = 1.0 * 10 um^2.
    assert_eq!(net.ground_capacitance, 10.0);
    assert_eq!(net.shapes, 1);
    assert!(net.coupling.is_empty());
    assert_eq!(result.total_resistance(), 1.0);
    assert_eq!(result.total_ground_capacitance(), 10.0);
}

#[test]
fn coupling_is_overlap_area_times_density_and_symmetric() {
    // M1 rectangle covers (0,0)..(10,10); M2 rectangle (2,3)..(4,6) overlaps it
    // in a 2x3 um region.
    let result = extract(
        &simple(vec![shape(METAL1, 0, 0, 10, 10), shape(METAL2, 2, 3, 4, 6)]),
        &deck("coupling\tM1\tM2\t0.5\n"),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 2);
    let first = &result.nets[0];
    let second = &result.nets[1];
    assert_eq!(first.net, "N$0");
    assert_eq!(second.net, "N$1");
    // C = 0.5 fF/um^2 * (2 * 3) um^2 = 3 fF, listed under both nets.
    assert_eq!(first.coupling.get("N$1"), Some(&3.0));
    assert_eq!(second.coupling.get("N$0"), Some(&3.0));
    assert_eq!(result.total_coupling(), 3.0);
    // The 10x10 square: R = 0.1 * 10 / 10, C = 1.0 * 100.
    assert_eq!(first.resistance, 0.1);
    assert_eq!(first.ground_capacitance, 100.0);
    // The 2x3 rectangle: C = 1.0 * 6.
    assert_eq!(second.ground_capacitance, 6.0);
}

#[test]
fn two_shapes_of_one_net_sum_deterministically() {
    // Two 1 um tall wires sharing an edge form one net.
    let result = extract(
        &simple(vec![
            shape(METAL1, 0, 0, 10, 1),
            shape(METAL1, 10, 0, 30, 1),
        ]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 1);
    let net = &result.nets[0];
    assert_eq!(net.shapes, 2);
    // R = 0.1 * 10/1 + 0.1 * 20/1.
    assert_eq!(net.resistance, 3.0);
    // C = 1.0 * (10 + 20).
    assert_eq!(net.ground_capacitance, 30.0);
}

#[test]
fn a_contact_bridges_the_layers_it_touches() {
    let result = extract(
        &simple(vec![
            shape(METAL1, 0, 0, 10, 1),
            shape(VIA, 5, 0, 6, 1),
            shape(METAL2, 0, 0, 10, 2),
        ]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 1);
    let net = &result.nets[0];
    assert_eq!(net.shapes, 3);
    // R = 0.1 * 10/1 + 0.1 * 10/2 (the contact carries no parasitics).
    assert_eq!(net.resistance, 1.5);
    assert_eq!(net.ground_capacitance, 30.0);
}

#[test]
fn hierarchy_transforms_are_applied() {
    // A leaf 10x1 wire rotated 90 degrees becomes 1x10.
    let leaf = cell("LEAF", vec![shape(METAL1, 0, 0, 10, 1)], Vec::new());
    let top = cell(
        "TOP",
        Vec::new(),
        vec![Instance {
            name: "leaf".to_string(),
            cell: "LEAF".to_string(),
            origin: (0, 0),
            transform: Transform::R90,
        }],
    );
    let result = extract(&layout(top, vec![leaf]), &deck("")).unwrap();
    assert_eq!(result.nets.len(), 1);
    // R = 0.1 * 10 / 1 is unchanged by the rotation (longer axis).
    assert_eq!(result.nets[0].resistance, 1.0);
    assert_eq!(result.nets[0].ground_capacitance, 10.0);
}

#[test]
fn a_zero_width_conductor_is_rejected() {
    let error = extract(&simple(vec![shape(METAL1, 0, 0, 10, 0)]), &deck("")).unwrap_err();
    assert!(error.0.contains("zero width"), "{error}");
}

#[test]
fn a_label_without_shapes_is_a_conflict() {
    let result = extract(&simple(vec![shape(LABEL, 0, 0, 1, 1)]), &deck("")).unwrap();
    assert!(result.nets.is_empty());
    assert_eq!(result.conflicts.len(), 1);
    assert!(result.conflicts[0].contains("touches no extracted shape"));
}
