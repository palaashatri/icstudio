//! Exact polygon extraction (issue #18, LVS half): shapes that meet only a
//! polygon's bounding rectangle must not connect, polygon shapes that really
//! touch or contain a shape must, and a polygon gate/diffusion overlap must
//! extract the exact channel width/length rather than the bounding-box
//! overlap.

use std::collections::{BTreeMap, BTreeSet};

use icstudio_lvs::{MismatchKind, RuleDeck, TerminalRole, extract};
use icstudio_project::{Geometry, Instance, Layout, LayoutCell, LayoutShape, Rect, Transform};

const METAL: u16 = 10;
const VIA: u16 = 11;
const POLY: u16 = 12;
const DIFF: u16 = 13;
const LABEL_A: u16 = 14;

fn deck() -> RuleDeck {
    RuleDeck::compile(&format!(
        "ICSTUDIO_LVS\t1\n\
         conductor\tMETAL\t{METAL}\t0\n\
         contact\tVIA\t{VIA}\t0\n\
         gate\tPOLY\t{POLY}\t0\n\
         diff\tDIFF\t{DIFF}\t0\n\
         label\ta\t{LABEL_A}\t0\n"
    ))
    .unwrap()
}

fn rect_shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn polygon_shape(layer: u16, points: &[(i64, i64)]) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Polygon(points.to_vec()),
    }
}

fn path_shape(layer: u16, points: &[(i64, i64)], width: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Path {
            points: points.to_vec(),
            width,
        },
    }
}

fn layout(shapes: Vec<LayoutShape>) -> Layout {
    let mut cells = BTreeMap::new();
    cells.insert(
        "TOP".to_string(),
        LayoutCell {
            labels: Vec::new(),
            name: "TOP".to_string(),
            shapes,
            instances: Vec::new(),
        },
    );
    Layout {
        name: "polygon_case".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    }
}

/// L-shaped metal: a 100x40 bottom bar and a 40x100 left bar. Its bounding
/// rectangle is 100x100, but the notch x 40..100 / y 40..100 is empty.
const L_SHAPE: &[(i64, i64)] = &[(0, 0), (100, 0), (100, 40), (40, 40), (40, 100), (0, 100)];

fn metal_net_count(shapes: Vec<LayoutShape>) -> usize {
    extract(&layout(shapes), &deck()).unwrap().nets.len()
}

#[test]
fn shape_in_polygon_notch_does_not_connect() {
    // Entirely inside the L's bounding rectangle, but in its empty notch.
    assert_eq!(
        metal_net_count(vec![
            polygon_shape(METAL, L_SHAPE),
            rect_shape(METAL, 60, 60, 80, 80),
        ]),
        2
    );
    // Touching only the bounding rectangle's far corner is likewise empty:
    // (100, 100) is a bounding-box corner, not a polygon point.
    assert_eq!(
        metal_net_count(vec![
            polygon_shape(METAL, L_SHAPE),
            rect_shape(METAL, 100, 100, 120, 120),
        ]),
        2
    );
    // Polygon against polygon: a triangle wholly in the notch does not meet
    // the L, although it lies inside the L's bounding rectangle.
    assert_eq!(
        metal_net_count(vec![
            polygon_shape(METAL, L_SHAPE),
            polygon_shape(METAL, &[(60, 60), (80, 60), (60, 80)]),
        ]),
        2
    );
}

#[test]
fn bent_path_does_not_connect_through_its_bounding_box() {
    // An L-shaped path of width 10 along the bottom and right edges. A
    // rectangle in the middle of its bounding box touches no part of the
    // stroked footprint; one crossing the horizontal arm does.
    let path = || path_shape(METAL, &[(0, 0), (100, 0), (100, 100)], 10);
    assert_eq!(
        metal_net_count(vec![path(), rect_shape(METAL, 20, 50, 30, 60)]),
        2
    );
    assert_eq!(
        metal_net_count(vec![path(), rect_shape(METAL, 20, -5, 30, 5)]),
        1
    );
}

#[test]
fn polygon_inside_a_rotated_instance_keeps_exact_connectivity() {
    // The leaf instance is rotated 90 degrees: the inside rectangle must
    // still join the polygon net and the notch rectangle must not, giving
    // exactly two nets in total.
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "LEAF".to_string(),
        shapes: vec![
            polygon_shape(METAL, L_SHAPE),
            rect_shape(METAL, 10, 10, 20, 20),
            rect_shape(METAL, 60, 60, 80, 80),
        ],
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: Vec::new(),
        instances: vec![Instance {
            name: "rotated".to_string(),
            cell: "LEAF".to_string(),
            origin: (1000, 0),
            transform: Transform::R90,
        }],
    };
    let mut cells = BTreeMap::new();
    cells.insert("LEAF".to_string(), leaf);
    cells.insert("TOP".to_string(), top);
    let layout = Layout {
        name: "rotated_polygon".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells,
    };
    assert_eq!(extract(&layout, &deck()).unwrap().nets.len(), 2);
}

#[test]
fn shape_inside_polygon_connects() {
    // Containment: the rectangle lies wholly inside the polygon's bottom bar.
    assert_eq!(
        metal_net_count(vec![
            polygon_shape(METAL, L_SHAPE),
            rect_shape(METAL, 10, 10, 20, 20),
        ]),
        1
    );
    // Polygon containment: a triangle wholly inside the bottom bar.
    assert_eq!(
        metal_net_count(vec![
            polygon_shape(METAL, L_SHAPE),
            polygon_shape(METAL, &[(10, 10), (20, 10), (10, 20)]),
        ]),
        1
    );
}

#[test]
fn shape_touching_polygon_edge_and_corner_connects() {
    // Edge contact: the rectangle shares the polygon edge segment x=100,
    // y 10..30 with the bottom bar's right edge.
    assert_eq!(
        metal_net_count(vec![
            polygon_shape(METAL, L_SHAPE),
            rect_shape(METAL, 100, 10, 120, 30),
        ]),
        1
    );
    // Corner contact: the rectangle meets the polygon only at the vertex
    // (100, 40), which still counts as touching for closed shapes.
    assert_eq!(
        metal_net_count(vec![
            polygon_shape(METAL, L_SHAPE),
            rect_shape(METAL, 100, 40, 120, 60),
        ]),
        1
    );
}

#[test]
fn label_in_polygon_notch_does_not_name_the_polygon_net() {
    let extraction = extract(
        &layout(vec![
            polygon_shape(METAL, L_SHAPE),
            rect_shape(LABEL_A, 60, 60, 80, 80),
        ]),
        &deck(),
    )
    .unwrap();
    assert_eq!(extraction.nets.len(), 1);
    assert!(!extraction.nets[0].labelled, "{:?}", extraction.nets);
    assert_eq!(extraction.conflicts.len(), 1, "{:?}", extraction.conflicts);
    assert_eq!(extraction.conflicts[0].kind, MismatchKind::LabelConflict);
    assert!(
        extraction.conflicts[0]
            .detail
            .contains("touches no extracted shape"),
        "{}",
        extraction.conflicts[0].detail
    );
}

fn single_mosfet(layout: &Layout) -> icstudio_lvs::ExtractedDevice {
    let extraction = extract(layout, &deck()).unwrap();
    assert_eq!(
        extraction.devices.len(),
        1,
        "expected one MOSFET, got {:?}",
        extraction.devices
    );
    let device = extraction.devices[0].clone();
    let terminals: BTreeSet<usize> = [
        device.terminal(TerminalRole::Drain).expect("drain"),
        device.terminal(TerminalRole::Gate).expect("gate"),
        device.terminal(TerminalRole::Source).expect("source"),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        terminals.len(),
        3,
        "terminals must be distinct nets: {device:?}"
    );
    device
}

#[test]
fn polygon_gate_partial_overlap_extracts_exact_overlap_width() {
    // Gate polygon: a horizontal bar (-20..120, 50..60) crossing the
    // diffusion (0..100, 0..120), a vertical bar to its right (110..120,
    // -20..130), and a top arm (110..210, 120..130). The bounding-box
    // overlap with the diffusion is 100x120, but the exact gate∩diffusion
    // region is only the 100x10 bar segment inside the diffusion.
    let gate = polygon_shape(
        POLY,
        &[
            (-20, 50),
            (110, 50),
            (110, -20),
            (120, -20),
            (120, 120),
            (210, 120),
            (210, 130),
            (110, 130),
            (110, 60),
            (-20, 60),
        ],
    );
    let device = single_mosfet(&layout(vec![
        gate,
        rect_shape(DIFF, 0, 0, 100, 120),
        rect_shape(VIA, 10, 10, 20, 20),   // bottom diffusion contact
        rect_shape(VIA, 10, 100, 20, 110), // top diffusion contact
        rect_shape(VIA, 112, 52, 118, 58), // gate contact, right of diffusion
    ]));
    assert_eq!(device.width_dbu, Some(100));
    assert_eq!(device.length_dbu, Some(10));
}

#[test]
fn polygon_diffusion_with_rect_gate_extracts_exact_overlap_width() {
    // Diffusion polygon: bottom bar (0..120, 0..100) plus a left arm
    // (0..40, 100..200). Its bounding box is 120x200, so a bounding-box
    // overlap with the gate stripe (50..60, -20..110) would claim width
    // 110; the exact overlap is 10x100.
    let diff = polygon_shape(
        DIFF,
        &[(0, 0), (120, 0), (120, 100), (40, 100), (40, 200), (0, 200)],
    );
    let device = single_mosfet(&layout(vec![
        diff,
        rect_shape(POLY, 50, -20, 60, 110),
        rect_shape(VIA, 10, 10, 20, 20),   // left diffusion contact
        rect_shape(VIA, 100, 10, 110, 20), // right diffusion contact
        rect_shape(VIA, 52, 102, 58, 108), // gate contact in the notch
    ]));
    assert_eq!(device.width_dbu, Some(100));
    assert_eq!(device.length_dbu, Some(10));
}

#[test]
fn diagonal_polygon_gate_extracts_exact_overlap_width_and_splits_diffusion() {
    // Slanted gate parallelogram crossing the diffusion (0..120, 0..100).
    // Its horizontal thickness is constantly 10, so the exact channel is
    // W=100 (diffusion height) by L=exact area 1000 / W = 10, and the
    // slanted cut must still separate source from drain.
    let gate = polygon_shape(POLY, &[(50, -20), (60, -20), (70, 120), (60, 120)]);
    let device = single_mosfet(&layout(vec![
        gate,
        rect_shape(DIFF, 0, 0, 120, 100),
        rect_shape(VIA, 10, 10, 20, 20),   // left diffusion contact
        rect_shape(VIA, 100, 10, 110, 20), // right diffusion contact
        rect_shape(VIA, 62, 110, 66, 114), // gate contact above the diffusion
    ]));
    assert_eq!(device.width_dbu, Some(100));
    assert_eq!(device.length_dbu, Some(10));
}

#[test]
fn concave_u_shaped_polygon_enclosing_separate_metal_island_keeps_distinct_nets() {
    // Concave U-shaped metal polygon spanning 0..100 x 0..100 with an open
    // notch x=20..80, y=20..100, and a separate metal island sitting strictly
    // inside that bounding-box notch.
    let u_metal = polygon_shape(
        METAL,
        &[
            (0, 0),
            (100, 0),
            (100, 100),
            (80, 100),
            (80, 20),
            (20, 20),
            (20, 100),
            (0, 100),
        ],
    );
    let notch_islands = [
        rect_shape(METAL, 40, 40, 60, 80),
        polygon_shape(METAL, &[(35, 35), (65, 35), (65, 85), (35, 85)]),
        path_shape(METAL, &[(50, 40), (50, 80)], 20),
    ];
    for island in notch_islands {
        let extraction = extract(
            &layout(vec![
                u_metal.clone(),
                island,
                rect_shape(LABEL_A, 45, 50, 55, 60),
            ]),
            &deck(),
        )
        .unwrap();
        assert!(
            extraction.conflicts.is_empty(),
            "notch island must not conflict: {:?}",
            extraction.conflicts
        );
        assert_eq!(
            extraction.nets.len(),
            2,
            "U polygon and enclosed notch island must stay on distinct nets: {:?}",
            extraction.nets
        );
        let a_net = extraction
            .nets
            .iter()
            .find(|net| net.name == "a")
            .expect("label 'a' names the island net");
        assert!(a_net.labelled);
        assert_eq!(a_net.shapes, 1);
    }
}

#[test]
fn u_shaped_path_gate_enclosing_diff_island_does_not_cut_or_extract_mosfet() {
    // U-shaped polysilicon path enclosing an isolated diffusion island inside
    // its bounding-box notch (and touching neither side of the diffusion).
    let u_gate = path_shape(POLY, &[(10, 100), (10, 10), (110, 10), (110, 100)], 20);
    let extraction = extract(
        &layout(vec![
            u_gate,
            rect_shape(DIFF, 40, 40, 80, 80),
            path_shape(DIFF, &[(40, 40), (80, 80)], 10),
        ]),
        &deck(),
    )
    .unwrap();
    assert!(
        extraction.devices.is_empty(),
        "isolated diffusion inside U-path notch must not form a MOSFET: {:?}",
        extraction.devices
    );
}

#[test]
fn bent_path_gate_extracts_exact_mosfet_width_and_length_not_bbox() {
    // Bent L-shaped gate path of width 10: horizontal bar y=50..60 crosses the
    // diffusion (0..100, 0..120), then bends upward at x=120 well to the right
    // of diffusion. Bounding-box overlap would claim L=120 instead of exact L=10.
    let gate = path_shape(POLY, &[(-20, 55), (120, 55), (120, 140)], 10);
    let device = single_mosfet(&layout(vec![
        gate,
        rect_shape(DIFF, 0, 0, 100, 120),
        rect_shape(VIA, 10, 10, 20, 20),
        rect_shape(VIA, 10, 100, 20, 110),
        rect_shape(VIA, 117, 130, 123, 136),
    ]));
    assert!(device.id.starts_with('M'));
    assert_eq!(device.width_dbu, Some(100));
    assert_eq!(device.length_dbu, Some(10));
}

#[test]
fn capacitor_with_u_notch_plate_and_path_plate_uses_exact_overlap() {
    let cap_deck = RuleDeck::compile(
        "ICSTUDIO_LVS\t1\n\
         conductor\tM1\t10\t0\n\
         conductor\tM2\t11\t0\n\
         capacitor\tCMIM\t12\t0\t1.0\n\
         label\tplus\t14\t0\n\
         label\tminus\t15\t0\n",
    )
    .unwrap();
    let u_plate = polygon_shape(
        10,
        &[
            (0, 0),
            (100, 0),
            (100, 100),
            (80, 100),
            (80, 20),
            (20, 20),
            (20, 100),
            (0, 100),
        ],
    );
    // Top plate (M2) and marker (CMIM) sit strictly inside M1's U-notch:
    // bounding boxes overlap heavily, but exact triple overlap is empty and
    // marker touches only M2 -> zero capacitors.
    let no_cap = extract(
        &layout(vec![
            u_plate.clone(),
            rect_shape(11, 30, 30, 70, 90),
            rect_shape(12, 35, 35, 65, 85),
        ]),
        &cap_deck,
    )
    .unwrap();
    assert!(
        no_cap.devices.is_empty(),
        "notch-enclosed capacitor must not falsely couple to U plate: {:?}",
        no_cap.devices
    );

    // Bent path plate overlapping a rect plate only on its 20um x 50um arm
    // (1000 um^2 at 1um=1000 DBU -> 1000 fF = 1e-12 F), not its full bbox.
    let with_cap = extract(
        &Layout {
            name: "path_cap".to_string(),
            dbu_in_meters: 1e-6,
            top: "TOP".to_string(),
            cells: [(
                "TOP".to_string(),
                LayoutCell {
                    labels: Vec::new(),
                    name: "TOP".to_string(),
                    shapes: vec![
                        path_shape(10, &[(0, 10), (100, 10), (100, 100)], 20),
                        rect_shape(11, 0, 0, 50, 80),
                        rect_shape(12, 0, 0, 120, 120),
                        rect_shape(14, 5, 5, 10, 10),
                        rect_shape(15, 5, 60, 10, 70),
                    ],
                    instances: Vec::new(),
                },
            )]
            .into_iter()
            .collect(),
        },
        &cap_deck,
    )
    .unwrap();
    assert_eq!(with_cap.devices.len(), 1);
    let cap = &with_cap.devices[0];
    assert!(cap.id.starts_with('C'));
    assert_eq!(cap.model.as_deref(), Some("CMIM"));
    // Path horizontal arm spans x=-10..110, y=0..20, overlapping rect 0..50 x 0..80
    // on exact area 50 * 20 = 1000 um^2 -> 1000 fF = 1e-12 F (not 50*80 = 4000 fF).
    let expected = 1000.0 * 1e-15;
    let actual = cap.value.expect("cap value");
    assert!(
        (actual - expected).abs() < 1e-18,
        "expected exact overlap capacitance {expected}, got {actual}"
    );
}
