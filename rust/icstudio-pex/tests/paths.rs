//! Exact path geometry in PEX: resistance from the centerline length and
//! width, capacitance from the exact footprint area, connectivity and
//! coupling from the footprint itself.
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

fn simple(shapes: Vec<LayoutShape>) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
    };
    Layout {
        name: "paths".to_string(),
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
fn resistance_is_sheet_times_length_over_width() {
    // A 3-4-5 diagonal of length 5 and width 1.
    let result = extract(
        &simple(vec![path_shape(METAL1, &[(0, 0), (3, 4)], 1)]),
        &deck(""),
    )
    .unwrap();
    let net = &result.nets[0];
    // R = 0.1 * 5 / 1 exactly.
    assert_eq!(net.resistance, 0.5);
    // Area: body 5 plus two unit caps, minus the two cap/body overlaps of
    // 11/24 each (verified exactly by an independent rational clip):
    // 5 + 2 - 22/24 = 73/12.
    assert!(
        (net.ground_capacitance - 73.0 / 12.0).abs() < 1e-12,
        "{}",
        net.ground_capacitance
    );
}

#[test]
fn l_shaped_path_area_is_the_exact_union() {
    // Two 12 x 2 rectangles overlapping in a 2 x 2 square: 44.
    let result = extract(
        &simple(vec![path_shape(METAL1, &[(0, 0), (10, 0), (10, 10)], 2)]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets[0].ground_capacitance, 44.0);
    // R = 0.1 * (10 + 10) / 2.
    assert_eq!(result.nets[0].resistance, 1.0);
}

#[test]
fn a_bent_path_connects_what_its_footprint_touches() {
    // The L path's footprint reaches x = 11 at y = 0 (cap corner), so the
    // rectangle at x = 11 touches it and shares the net. A rectangle at
    // (12, 12) touches only the bounding-box corner, which is not drawn.
    let result = extract(
        &simple(vec![
            path_shape(METAL1, &[(0, 0), (10, 0), (10, 10)], 2),
            rect_shape(METAL1, 11, 0, 13, 1),
        ]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 1);
    assert_eq!(result.nets[0].shapes, 2);

    let result = extract(
        &simple(vec![
            path_shape(METAL1, &[(0, 0), (10, 0), (10, 10)], 2),
            rect_shape(METAL1, 12, 12, 14, 14),
        ]),
        &deck(""),
    )
    .unwrap();
    assert_eq!(result.nets.len(), 2);
}

#[test]
fn path_coupling_uses_the_piece_overlap() {
    // M2 rectangle [2,8] x [-1,1] overlaps the straight M1 path body
    // [0,10] x [-1,1] in an 6 x 2 region; it is clear of both caps.
    let result = extract(
        &simple(vec![
            path_shape(METAL1, &[(0, 0), (10, 0)], 2),
            rect_shape(METAL2, 2, -1, 8, 1),
        ]),
        &deck("coupling\tM1\tM2\t0.5\n"),
    )
    .unwrap();
    assert_eq!(result.total_coupling(), 6.0);
}

#[test]
fn zero_width_paths_are_rejected() {
    let error = extract(
        &simple(vec![path_shape(METAL1, &[(0, 0), (10, 0)], 0)]),
        &deck(""),
    )
    .unwrap_err();
    assert!(error.0.contains("zero width"), "{error}");
}
