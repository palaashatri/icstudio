//! Exact polygon behaviour in PEX: shoelace areas, exact rectangle-polygon
//! coupling overlap, exact polygon-polygon coupling overlap, and exact
//! connectivity.
//!
//! Every fixture uses a database unit of one micrometre (`1e-6` m), so the
//! square-micrometre conversion factor is exactly `1.0`.

use std::collections::BTreeMap;

use icstudio_pex::{PexRuleDeck, extract};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};

const METAL1: u16 = 1;
const METAL2: u16 = 2;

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

fn simple(shapes: Vec<LayoutShape>) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
    };
    Layout {
        name: "polygons".to_string(),
        dbu_in_meters: 1e-6,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), cell)]),
    }
}

fn deck(extra: &str) -> PexRuleDeck {
    let text = format!(
        "ICSTUDIO_PEX\t1\n\
conductor\tM1\t{METAL1}\t0\t0.1\t1.0\n\
conductor\tM2\t{METAL2}\t0\t0.1\t1.0\n{extra}"
    );
    PexRuleDeck::compile(&text).unwrap()
}

#[test]
fn triangle_area_and_resistance_are_exact() {
    // Right triangle with base 10 and height 2: area 10, and the average-width
    // convention gives length 10, width 1, so R = 0.1 * 10 / 1.
    let result = extract(
        &simple(vec![polygon_shape(METAL1, &[(0, 0), (10, 0), (0, 2)])]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 1);
    let net = &result.nets[0];
    assert_eq!(net.ground_capacitance, 10.0);
    assert_eq!(net.resistance, 1.0);
}

#[test]
fn concave_polygon_area_uses_the_shoelace_sum() {
    // L shape: 2x2 square minus a 1x1 notch = area 3.
    let result = extract(
        &simple(vec![polygon_shape(
            METAL1,
            &[(0, 0), (2, 0), (2, 1), (1, 1), (1, 2), (0, 2)],
        )]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets[0].ground_capacitance, 3.0);
}

#[test]
fn polygon_rectangle_coupling_overlap_is_exact() {
    // Triangle x + y <= 6 and the rectangle [2,4] x [2,4] overlap in the
    // right triangle with legs 2: area 2. C = 0.5 * 2.
    let result = extract(
        &simple(vec![
            polygon_shape(METAL1, &[(0, 0), (6, 0), (0, 6)]),
            rect_shape(METAL2, 2, 2, 4, 4),
        ]),
        &deck("coupling\tM1\tM2\t0.5\n"),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 2);
    assert_eq!(result.nets[0].coupling.get("N$1"), Some(&1.0));
    assert_eq!(result.nets[1].coupling.get("N$0"), Some(&1.0));
    assert_eq!(result.total_coupling(), 1.0);
}

#[test]
fn polygon_polygon_coupling_uses_the_exact_overlap_not_the_bbox() {
    // Two right triangles whose bounding boxes overlap in a 5x10 = 50
    // rectangle, but whose true overlap is {x >= 5, x + y <= 10}: a right
    // triangle with legs 5, area 12.5. C = 1.0 * 12.5.
    let result = extract(
        &simple(vec![
            polygon_shape(METAL1, &[(0, 0), (10, 0), (0, 10)]),
            polygon_shape(METAL2, &[(5, 0), (15, 0), (5, 10)]),
        ]),
        &deck("coupling\tM1\tM2\t1.0\n"),
    )
    .unwrap();
    assert_eq!(result.total_coupling(), 12.5);
}

#[test]
fn polygon_polygon_coupling_ignores_bbox_only_overlap() {
    // The bounding boxes overlap in a 5x5 square, but the shapes meet only at
    // the single point (5,5): the exact overlap is zero, so no coupling.
    let result = extract(
        &simple(vec![
            polygon_shape(METAL1, &[(0, 0), (10, 0), (0, 10)]),
            polygon_shape(METAL2, &[(5, 5), (15, 5), (5, 15)]),
        ]),
        &deck("coupling\tM1\tM2\t1.0\n"),
    )
    .unwrap();
    assert_eq!(result.total_coupling(), 0.0);
}

#[test]
fn polygon_polygon_coupling_is_exact_for_a_rotated_pair() {
    // Diamond |x-2| + |y-2| <= 2 against [1,5] x [1,2]: the overlap is 5/2,
    // so C = 0.5 * 5/2 = 1.25 (both values exactly representable in f64).
    let result = extract(
        &simple(vec![
            polygon_shape(METAL1, &[(0, 2), (2, 4), (4, 2), (2, 0)]),
            polygon_shape(METAL2, &[(1, 1), (5, 1), (5, 2), (1, 2)]),
        ]),
        &deck("coupling\tM1\tM2\t0.5\n"),
    )
    .unwrap();
    assert_eq!(result.total_coupling(), 1.25);
}

#[test]
fn polygon_connectivity_uses_the_exact_shape_not_the_bbox() {
    // The square sits in the L's notch: bounding boxes touch, shapes do not.
    let result = extract(
        &simple(vec![
            polygon_shape(
                METAL1,
                &[(0, 0), (10, 0), (10, 4), (4, 4), (4, 10), (0, 10)],
            ),
            polygon_shape(METAL1, &[(5, 5), (10, 5), (10, 10), (5, 10)]),
        ]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 2);
}

#[test]
fn touching_polygon_and_rectangle_share_a_net() {
    let result = extract(
        &simple(vec![
            polygon_shape(METAL1, &[(0, 0), (10, 0), (0, 10)]),
            rect_shape(METAL1, 5, 0, 15, 2),
        ]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 1);
    assert_eq!(result.nets[0].shapes, 2);
}
