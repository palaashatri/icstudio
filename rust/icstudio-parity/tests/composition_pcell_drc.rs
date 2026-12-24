//! Composition 1: PCell -> layout -> DRC.
//!
//! The structural `nmos` and `pmos` PCells of `icstudio-models` are generated
//! over the `sky130_style` device package, placed as instances in one
//! hierarchical layout, and checked by the `icstudio-drc` engine with a
//! width/spacing deck over every package layer (diff, poly, metal1 drawing,
//! and the metal1/pin contact marker).
//!
//! Bounded: the MOSFET gate metal is exactly the gate contact and touches the
//! source/drain metal at a corner. The reference spacing engine uses
//! rectangle-expansion semantics (see `icstudio-drc`), so a corner contact is
//! reported as a spacing violation. The clean deck therefore leaves metal1
//! spacing out, and a second deck records those exact corner markers: four per
//! MOSFET, all with the documented 100 x 100 DBU expansion marker.

use std::collections::BTreeMap;

use icstudio_drc::{DrcReport, RuleDeck, run};
use icstudio_models::{MosPcell, PcellAbi};
use icstudio_pdk::DevicePackage;
use icstudio_project::{Geometry, Instance, Layout, LayoutCell, LayoutShape, Transform};

/// Parameter set shared by both MOSFET PCells.
const W: &str = "1u";
const L: &str = "0.15u";
const FINGERS: u32 = 2;
/// Vertical gap between the two placed MOSFETs, in database units.
const PLACEMENT_GAP: i64 = 500;

fn parameters(w: &str, l: &str, fingers: u32) -> BTreeMap<String, String> {
    BTreeMap::from([
        ("w".to_string(), w.to_string()),
        ("l".to_string(), l.to_string()),
        ("fingers".to_string(), fingers.to_string()),
    ])
}

/// Bounding box `(min_x, min_y, max_x, max_y)` of a cell's shapes.
fn extent(shapes: &[LayoutShape]) -> (i64, i64, i64, i64) {
    let mut bounds = (i64::MAX, i64::MAX, i64::MIN, i64::MIN);
    for shape in shapes {
        let Geometry::Rectangle(rect) = &shape.geometry else {
            panic!("device PCells emit only rectangles");
        };
        bounds.0 = bounds.0.min(rect.min_x);
        bounds.1 = bounds.1.min(rect.min_y);
        bounds.2 = bounds.2.max(rect.max_x);
        bounds.3 = bounds.3.max(rect.max_y);
    }
    bounds
}

/// One top cell instancing the `nmos` and `pmos` PCell layouts, the latter
/// shifted above the former by [`PLACEMENT_GAP`].
fn composed_layout() -> (Layout, i64) {
    let package = DevicePackage::sky130_style();
    let nmos = MosPcell::nmos(&package)
        .expect("nmos PCell over the structural package")
        .evaluate(&parameters(W, L, FINGERS))
        .expect("nmos layout");
    let pmos = MosPcell::pmos(&package)
        .expect("pmos PCell over the structural package")
        .evaluate(&parameters(W, L, FINGERS))
        .expect("pmos layout");

    // The structural clean-room package declares no well or implant layers,
    // so the two polarities draw the same topology and differ only in name.
    assert_eq!(
        nmos.cells["nmos"].shapes, pmos.cells["pmos"].shapes,
        "nmos and pmos must draw the same structural topology"
    );

    let nmos_cell = nmos.cells["nmos"].clone();
    let pmos_cell = pmos.cells["pmos"].clone();
    let bounds = extent(&nmos_cell.shapes);
    let width = bounds.2 - bounds.0;
    let height = bounds.3 - bounds.1;
    // Documented topology: width = fingers * (l + 2l) + 2l, height = w + 2l.
    assert_eq!(
        width,
        i64::from(FINGERS) * (150 + 300) + 300,
        "MOSFET PCell width"
    );
    assert_eq!(height, 1000 + 2 * 150, "MOSFET height");

    let offset = height + PLACEMENT_GAP;
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: Vec::new(),
        instances: vec![
            Instance {
                name: "MN".to_string(),
                cell: "nmos".to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            },
            Instance {
                name: "MP".to_string(),
                cell: "pmos".to_string(),
                origin: (0, offset),
                transform: Transform::R0,
            },
        ],
    };
    let cells = BTreeMap::from([
        ("TOP".to_string(), top),
        ("nmos".to_string(), nmos_cell),
        ("pmos".to_string(), pmos_cell),
    ]);
    (
        Layout {
            name: "composed_devices".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        },
        offset,
    )
}

/// Every package layer with width checks, plus diff/poly/contact spacing that
/// the generated geometry satisfies.
const CLEAN_DECK: &str = "ICSTUDIO_DRC\t1\n\
layer\tDIFF\t900\t0\n\
layer\tPOLY\t901\t0\n\
layer\tM1\t68\t20\n\
layer\tCONTACT\t68\t16\n\
rule\tDIFF.WIDTH\tmin_width\tDIFF\t100\n\
rule\tPOLY.WIDTH\tmin_width\tPOLY\t100\n\
rule\tM1.WIDTH\tmin_width\tM1\t100\n\
rule\tCONTACT.WIDTH\tmin_width\tCONTACT\t100\n\
rule\tDIFF.SPACE\tmin_spacing\tDIFF\tDIFF\t400\n\
rule\tPOLY.SPACE\tmin_spacing\tPOLY\tPOLY\t200\n\
rule\tCONTACT.SPACE\tmin_spacing\tCONTACT\tCONTACT\t100\n";

#[test]
fn pcell_layouts_compose_into_a_drc_clean_hierarchy() {
    let (layout, _) = composed_layout();
    let deck = RuleDeck::compile(CLEAN_DECK).expect("clean deck compiles");
    let report = run(&layout, &deck).expect("DRC runs over the composed layout");

    assert!(
        report.violations.is_empty(),
        "expected a clean report, got {:#?}",
        report.violations
    );
    assert_eq!(report.checked_rules, 7);
    // 13 shapes per MOSFET (1 diff, 2 poly, 3+2 contacts, 3+2 metals).
    assert_eq!(report.checked_shapes, 26);

    // The report is the persisted form: JSON round-trips exactly.
    let decoded = DrcReport::from_json(&report.to_json()).expect("report JSON parses");
    assert_eq!(decoded, report);
}

#[test]
fn the_corner_touching_gate_metal_is_recorded_exactly() {
    let (layout, offset) = composed_layout();
    let deck = RuleDeck::compile(
        "ICSTUDIO_DRC\t1\nlayer\tM1\t68\t20\nrule\tM1.SPACE\tmin_spacing\tM1\tM1\t100\n",
    )
    .expect("spacing deck compiles");
    let report = run(&layout, &deck).expect("DRC runs over the composed layout");

    // Four corner contacts per MOSFET: each source/drain metal touches the
    // neighbouring gate metal(s) at exactly one corner.
    assert_eq!(report.violations.len(), 8, "{:#?}", report.violations);
    let mut recorded: Vec<(String, i64, i64, i64, i64)> = report
        .violations
        .iter()
        .map(|violation| {
            assert_eq!(violation.rule, "M1.SPACE");
            let marker = violation.marker;
            assert_eq!(
                (marker.max_x - marker.min_x, marker.max_y - marker.min_y),
                (100, 100),
                "expansion marker of a corner contact"
            );
            (
                violation.cell.clone(),
                marker.min_x,
                marker.min_y,
                marker.max_x,
                marker.max_y,
            )
        })
        .collect();
    recorded.sort();
    let mut expected: Vec<(String, i64, i64, i64, i64)> = [300, 350, 750, 800]
        .into_iter()
        .flat_map(|x| {
            [
                ("nmos".to_string(), x, 1150, x + 100, 1250),
                ("pmos".to_string(), x, offset + 1150, x + 100, offset + 1250),
            ]
        })
        .collect();
    expected.sort();
    assert_eq!(recorded, expected);
}
