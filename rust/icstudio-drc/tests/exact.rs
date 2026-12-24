//! Exact polygon geometry in the DRC engine: widths and distances that the
//! bounding-box approximation gets wrong, and exact markers.

use std::collections::BTreeMap;

use icstudio_drc::{RuleDeck, run};
use icstudio_project::{Geometry, Instance, Layout, LayoutCell, LayoutShape, Rect, Transform};

fn header() -> &'static str {
    "ICSTUDIO_DRC\t1\n"
}

fn rect_shape(
    layer: u16,
    datatype: u16,
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
) -> LayoutShape {
    LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn polygon_shape(layer: u16, datatype: u16, points: &[(i64, i64)]) -> LayoutShape {
    LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Polygon(points.to_vec()),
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

fn layout(name: &str, top: &str, cells: Vec<LayoutCell>) -> Layout {
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-9,
        top: top.to_string(),
        cells: cells
            .into_iter()
            .map(|cell| (cell.name.clone(), cell))
            .collect::<BTreeMap<_, _>>(),
    }
}

fn single(shapes: Vec<LayoutShape>) -> Layout {
    layout("EXACT", "TOP", vec![cell("TOP", shapes, vec![])])
}

fn deck(rules: &str) -> RuleDeck {
    RuleDeck::compile(&format!("{}{rules}", header())).unwrap()
}

/// L shape with 4-DBU-wide arms inside a 10 x 10 bounding box.
const L_SHAPE: [(i64, i64); 6] = [(0, 0), (10, 0), (10, 4), (4, 4), (4, 10), (0, 10)];

#[test]
fn l_shaped_polygon_is_measured_by_its_true_width() {
    // The bounding box is 10 x 10, but every arm is 4 wide. Exactly 4 is
    // legal (strictly-below semantics); 5 is a violation.
    let deck = |value: i64| {
        deck(&format!(
            "layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t{value}\n"
        ))
    };
    let layout = single(vec![polygon_shape(1, 0, &L_SHAPE)]);
    assert!(run(&layout, &deck(4)).unwrap().violations.is_empty());
    let report = run(&layout, &deck(5)).unwrap();
    assert_eq!(report.violations.len(), 1);
    // The marker is the offending polygon's exact bounding box.
    assert_eq!(
        report.violations[0].marker,
        Rect::new(0, 0, 10, 10).unwrap()
    );
}

#[test]
fn thin_diagonal_polygon_violates_despite_a_large_bbox() {
    // A 1-wide diagonal parallelogram: true width 1/sqrt(2), bounding box
    // 100 x 101. A bounding-box width check (min extent 100) would pass.
    let sliver = [(0, 0), (100, 100), (100, 101), (0, 1)];
    let layout = single(vec![polygon_shape(1, 0, &sliver)]);
    let report = run(
        &layout,
        &deck("layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t1\n"),
    )
    .unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(
        report.violations[0].marker,
        Rect::new(0, 0, 100, 101).unwrap()
    );
}

#[test]
fn sharp_spike_is_caught_by_the_vertex_to_edge_convention() {
    // Every edge pair of a triangle is adjacent, so only the vertex against
    // the opposite edge measures it. This isosceles triangle is exactly 2 tall
    // (its other altitudes are longer).
    let spike = [(0, 0), (100, 0), (50, 2)];
    let layout = single(vec![polygon_shape(1, 0, &spike)]);
    let deck = |value: i64| {
        deck(&format!(
            "layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t{value}\n"
        ))
    };
    assert!(run(&layout, &deck(2)).unwrap().violations.is_empty());
    assert_eq!(run(&layout, &deck(3)).unwrap().violations.len(), 1);
}

#[test]
fn concave_polygons_with_overlapping_bboxes_are_separated() {
    // The square sits in the L's notch: the bounding boxes overlap, but the
    // shapes are exactly 1 DBU apart. A bounding-box spacing test would flag.
    let square = [(5, 5), (10, 5), (10, 10), (5, 10)];
    let layout = single(vec![
        polygon_shape(1, 0, &L_SHAPE),
        polygon_shape(1, 0, &square),
    ]);
    let report = run(
        &layout,
        &deck("layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t1\n"),
    )
    .unwrap();
    assert!(report.violations.is_empty(), "{report:?}");
}

#[test]
fn truly_violating_polygon_pair_produces_exactly_one_marker() {
    let square = [(5, 5), (10, 5), (10, 10), (5, 10)];
    let layout = single(vec![
        polygon_shape(1, 0, &L_SHAPE),
        polygon_shape(1, 0, &square),
    ]);
    let report = run(
        &layout,
        &deck("layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t2\n"),
    )
    .unwrap();
    assert_eq!(report.violations.len(), 1);
    // Expanded first bounding box intersected with the second bounding box.
    assert_eq!(
        report.violations[0].marker,
        Rect::new(5, 5, 10, 10).unwrap()
    );
}

#[test]
fn rectangle_polygon_spacing_ignores_the_polygon_notch() {
    // The rectangle is 1 DBU from the L shape, inside its bounding box.
    let layout = single(vec![
        polygon_shape(1, 0, &L_SHAPE),
        rect_shape(1, 0, 5, 5, 6, 6),
    ]);
    let report = run(
        &layout,
        &deck("layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t1\n"),
    )
    .unwrap();
    assert!(report.violations.is_empty(), "{report:?}");
    let report = run(
        &layout,
        &deck("layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t2\n"),
    )
    .unwrap();
    assert_eq!(report.violations.len(), 1);
}

#[test]
fn diagonal_rectangle_gap_is_measured_euclidean_not_per_axis() {
    // Gaps of 9 and 9 are 12.7 apart, beyond a 10 DBU rule, although each axis
    // gap alone is below it.
    let layout = single(vec![
        rect_shape(1, 0, 0, 0, 10, 10),
        rect_shape(1, 0, 19, 19, 29, 29),
    ]);
    let report = run(
        &layout,
        &deck("layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t10\n"),
    )
    .unwrap();
    assert!(report.violations.is_empty(), "{report:?}");
}

#[test]
fn polygon_vertices_are_transformed_exactly() {
    let leaf = cell("LEAF", vec![polygon_shape(1, 0, &L_SHAPE)], vec![]);
    let top = cell(
        "TOP",
        vec![],
        vec![Instance {
            name: "rotated".to_string(),
            cell: "LEAF".to_string(),
            origin: (10, 20),
            transform: Transform::R90,
        }],
    );
    let layout = layout("HIER", "TOP", vec![leaf, top]);
    let report = run(
        &layout,
        &deck("layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t5\n"),
    )
    .unwrap();
    assert_eq!(report.checked_shapes, 1);
    assert_eq!(report.violations.len(), 1);
    // R90 maps (x, y) to (-y, x), so [0,10]^2 becomes [-10,0] x [0,10],
    // translated by (10, 20).
    assert_eq!(
        report.violations[0].marker,
        Rect::new(0, 20, 10, 30).unwrap()
    );
}

#[test]
fn enclosure_uses_exact_containment_for_polygons() {
    let deck = |value: i64| {
        deck(&format!(
            "layer\tM1\t1\t0\nlayer\tM2\t2\t0\nrule\tE\tenclosure\tM2\tM1\t{value}\n"
        ))
    };
    // The rectangle sits in the L's notch: inside the outer bounding box, but
    // outside the polygon.
    let layout = single(vec![
        polygon_shape(2, 0, &L_SHAPE),
        rect_shape(1, 0, 5, 5, 6, 6),
    ]);
    assert_eq!(run(&layout, &deck(0)).unwrap().violations.len(), 1);

    // A rectangle in the arm is enclosed with exactly 1 DBU to spare.
    let layout = single(vec![
        polygon_shape(2, 0, &L_SHAPE),
        rect_shape(1, 0, 1, 1, 3, 3),
    ]);
    assert!(run(&layout, &deck(1)).unwrap().violations.is_empty());
    assert_eq!(run(&layout, &deck(2)).unwrap().violations.len(), 1);
}

#[test]
fn rect_abutting_polygon_forming_wide_wire_passes_min_width() {
    // 60-wide rectangle abutting an L-shaped polygon whose bottom bar is 60 wide
    // forms a >=120-wide wire, passing min_width=100 (Issue #18).
    let deck = |value: i64| {
        deck(&format!(
            "layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t{value}\n"
        ))
    };
    let merged = single(vec![
        rect_shape(1, 0, 0, 0, 240, 60),
        polygon_shape(
            1,
            0,
            &[
                (0, 60),
                (240, 60),
                (240, 240),
                (120, 240),
                (120, 120),
                (0, 120),
            ],
        ),
    ]);
    assert!(run(&merged, &deck(100)).unwrap().violations.is_empty());
    assert!(run(&merged, &deck(120)).unwrap().violations.is_empty());
    assert_eq!(run(&merged, &deck(121)).unwrap().violations.len(), 1);

    // 40-wide rect abutting 50-wide polygon -> 90 wide, fails W=100.
    let too_narrow = single(vec![
        rect_shape(1, 0, 0, 0, 200, 40),
        polygon_shape(1, 0, &[(0, 40), (200, 40), (200, 90), (0, 90)]),
    ]);
    assert_eq!(run(&too_narrow, &deck(100)).unwrap().violations.len(), 1);
}

#[test]
fn u_notch_polygon_spacing_uses_exact_geometry_not_bbox() {
    let deck = |value: i64| {
        deck(&format!(
            "layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t{value}\n"
        ))
    };
    // Concave U-shaped polygon enclosing a separate metal island inside its
    // bounding-box notch, 20 DBU clear of left/right arms and 50 DBU from bottom.
    let u_poly = [
        (0, 0),
        (300, 0),
        (300, 300),
        (200, 300),
        (200, 100),
        (100, 100),
        (100, 300),
        (0, 300),
    ];
    let island = [(120, 150), (180, 150), (180, 250), (120, 250)];
    let layout = single(vec![
        polygon_shape(1, 0, &u_poly),
        polygon_shape(1, 0, &island),
    ]);
    assert!(run(&layout, &deck(20)).unwrap().violations.is_empty());
    assert_eq!(run(&layout, &deck(21)).unwrap().violations.len(), 1);
}

#[test]
fn euclidean_corner_spacing_is_exact_for_polygons_and_paths() {
    let deck = |value: i64| {
        deck(&format!(
            "layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t{value}\n"
        ))
    };
    // 3-4-5 right triangle gap: dx=60, dy=80 -> exact Euclidean distance = 100.
    let poly_pair = single(vec![
        polygon_shape(1, 0, &[(0, 0), (100, 0), (100, 100), (0, 100)]),
        polygon_shape(1, 0, &[(160, 180), (260, 180), (260, 280), (160, 280)]),
    ]);
    assert!(run(&poly_pair, &deck(100)).unwrap().violations.is_empty());
    assert_eq!(run(&poly_pair, &deck(101)).unwrap().violations.len(), 1);

    // Non-integral corner gap: dx=70, dy=70 -> sqrt(9800) = 98.99 < 100 -> fail;
    // dx=71, dy=71 -> sqrt(10082) = 100.41 >= 100 -> pass.
    let path_close = single(vec![
        LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Path {
                points: vec![(0, 0), (80, 0)],
                width: 40, // cap extends to x=100, y=20
            },
        },
        LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Path {
                points: vec![(190, 110), (290, 110)],
                width: 40, // cap starts at x=170, y=90 -> dx=70, dy=70
            },
        },
    ]);
    assert_eq!(run(&path_close, &deck(100)).unwrap().violations.len(), 1);

    let path_clear = single(vec![
        LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Path {
                points: vec![(0, 0), (80, 0)],
                width: 40,
            },
        },
        LayoutShape {
            layer: 1,
            datatype: 0,
            geometry: Geometry::Path {
                points: vec![(191, 111), (291, 111)],
                width: 40, // cap starts at x=171, y=91 -> dx=71, dy=71
            },
        },
    ]);
    assert!(run(&path_clear, &deck(100)).unwrap().violations.is_empty());
}
