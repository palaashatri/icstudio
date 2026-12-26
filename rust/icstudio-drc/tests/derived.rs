//! Derived layers (boolean and sizing), the `empty` rule, and notch spacing
//! inside one merged region.

use std::collections::BTreeMap;

use icstudio_drc::{DrcReport, RuleDeck, run};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};

/// Runs `body` (deck directives) over rectangles `(layer, [x0, y0, x1, y1])`.
fn check(shapes: &[(u16, [i64; 4])], body: &str) -> DrcReport {
    let shapes = shapes
        .iter()
        .map(|&(layer, [x0, y0, x1, y1])| LayoutShape {
            layer,
            datatype: 0,
            geometry: Geometry::Rectangle(Rect::new(x0, y0, x1, y1).unwrap()),
        })
        .collect();
    let cell = LayoutCell {
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
        labels: Vec::new(),
    };
    let layout = Layout {
        name: "L".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), cell)]),
    };
    let text =
        format!("ICSTUDIO_DRC\t1\nlayer\tA\t1\t0\nlayer\tB\t2\t0\n{body}").replace(' ', "\t");
    run(&layout, &RuleDeck::compile(&text).unwrap()).unwrap()
}

fn markers(report: &DrcReport) -> Vec<[i64; 4]> {
    report
        .violations
        .iter()
        .map(|v| {
            [
                v.marker.min_x,
                v.marker.min_y,
                v.marker.max_x,
                v.marker.max_y,
            ]
        })
        .collect()
}

/// Two crossing bars: A is horizontal, B is vertical.
const CROSS: [(u16, [i64; 4]); 2] = [(1, [0, 40, 100, 60]), (2, [40, 0, 60, 100])];

#[test]
fn booleans_produce_exact_regions() {
    let and = check(&CROSS, "derive X and A B\nrule R empty X\n");
    assert_eq!(markers(&and), [[40, 40, 60, 60]]);
    assert_eq!(and.checked_shapes, 2);
    // A NOT B leaves the two arms left and right of B.
    let not = check(&CROSS, "derive X not A B\nrule R empty X\n");
    assert_eq!(markers(&not), [[0, 40, 40, 60], [60, 40, 100, 60]]);
    // XOR is four arms meeting only at corners of the removed overlap.
    let xor = check(&CROSS, "derive X xor A B\nrule R empty X\n");
    assert_eq!(xor.violations.len(), 4);
    let or = check(&CROSS, "derive X or A B\nrule R empty X\n");
    assert_eq!(markers(&or), [[0, 0, 100, 100]]);
}

#[test]
fn sizing_grows_and_shrinks() {
    let shapes = [(1, [0, 0, 100, 100])];
    let grown = check(&shapes, "derive X size A 5\nrule R empty X\n");
    assert_eq!(markers(&grown), [[-5, -5, 105, 105]]);
    let shrunk = check(&shapes, "derive X size A -30\nrule R empty X\n");
    assert_eq!(markers(&shrunk), [[30, 30, 70, 70]]);
    let gone = check(&shapes, "derive X size A -50\nrule R empty X\n");
    assert!(gone.violations.is_empty());
    // Shrink then grow removes a 10-wide tail but keeps the body: the
    // classic way to select wide metal.
    let with_tail = [(1, [0, 0, 100, 100]), (1, [100, 40, 200, 50])];
    let wide = check(
        &with_tail,
        "derive T size A -20\nderive WIDE size T 20\nrule R empty WIDE\n",
    );
    assert_eq!(markers(&wide), [[0, 0, 100, 100]]);
}

#[test]
fn rules_apply_to_derived_layers() {
    let report = check(&CROSS, "derive X and A B\nrule W min_width X 30\n");
    assert_eq!(markers(&report), [[40, 40, 60, 60]]);
}

#[test]
fn abutting_pieces_are_not_a_notch_but_a_real_slot_is() {
    let row = [
        (1, [0, 0, 10, 50]),
        (1, [10, 0, 20, 50]),
        (1, [20, 0, 30, 50]),
    ];
    assert!(
        check(&row, "rule S min_spacing A A 15\n")
            .violations
            .is_empty()
    );
    // A U shape: two arms 10 apart, joined at the bottom.
    let u = [
        (1, [0, 0, 50, 20]),
        (1, [0, 20, 20, 80]),
        (1, [30, 20, 50, 80]),
    ];
    assert_eq!(check(&u, "rule S min_spacing A A 15\n").violations.len(), 1);
}

#[test]
fn derive_errors_name_the_line() {
    for (text, expected) in [
        (
            "derive\tX\tnand\tA\tA",
            "line 3: unknown derive operation 'nand'; expected and, or, not, xor, or size",
        ),
        ("derive\tX\tand\tA\tZ", "line 3: unknown layer 'Z'"),
        ("derive\tA\tand\tA\tA", "line 3: duplicate layer name 'A'"),
        ("derive\tX\tsize\tA\tbig", "line 3: invalid DBU value 'big'"),
    ] {
        let deck = format!("ICSTUDIO_DRC\t1\nlayer\tA\t1\t0\n{text}\n");
        assert_eq!(RuleDeck::compile(&deck).unwrap_err().0, expected);
    }
}

#[test]
fn a_drawn_layer_cannot_alias_derived_layers() {
    let deck = "ICSTUDIO_DRC\t1\nlayer\tA\t1\t0\nlayer\tP\t65535\t0\n";
    RuleDeck::compile(deck).expect("the number is free without derivations");
    let error = RuleDeck::compile(&format!("{deck}derive\tX\tor\tA\tA\n")).unwrap_err();
    assert!(error.0.contains("layer 'P'"), "{error:?}");
}

#[test]
fn eroding_at_the_edge_of_the_coordinate_range_does_not_overflow() {
    let report = check(
        &[(1, [i64::MAX - 100, 0, i64::MAX - 10, 100])],
        "derive\tX\tsize\tA\t-6\nrule\tE\tempty\tX\n",
    );
    assert_eq!(markers(&report), [[i64::MAX - 94, 6, i64::MAX - 16, 94]]);
}

#[test]
fn zero_area_geometry_is_refused_rather_than_dropped() {
    let line = LayoutShape {
        layer: 1,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect {
            min_x: 10,
            min_y: 0,
            max_x: 10,
            max_y: 100,
        }),
    };
    let cell = LayoutCell {
        name: "TOP".to_string(),
        shapes: vec![line],
        instances: Vec::new(),
        labels: Vec::new(),
    };
    let layout = Layout {
        name: "L".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), cell)]),
    };
    let deck = "ICSTUDIO_DRC\t1\nlayer\tA\t1\t0\nderive\tX\tsize\tA\t0\n";
    let error = run(&layout, &RuleDeck::compile(deck).unwrap()).unwrap_err();
    assert!(error.0.contains("zero-area"), "{error:?}");
}

#[test]
fn abutting_polygons_and_paths_are_not_a_notch_either() {
    let deck = "ICSTUDIO_DRC\t1\nlayer\tA\t1\t0\nrule\tS\tmin_spacing\tA\tA\t15\n";
    let polygon = |x: i64| Geometry::Polygon(vec![(x, 0), (x + 10, 0), (x + 10, 50), (x, 50)]);
    let path = |x: i64| Geometry::Path {
        points: vec![(x + 5, 0), (x + 5, 50)],
        width: 10,
    };
    for geometries in [
        [polygon(0), polygon(10), polygon(20)],
        [path(0), path(10), path(20)],
    ] {
        let cell = LayoutCell {
            name: "TOP".to_string(),
            shapes: geometries
                .into_iter()
                .map(|geometry| LayoutShape {
                    layer: 1,
                    datatype: 0,
                    geometry,
                })
                .collect(),
            instances: Vec::new(),
            labels: Vec::new(),
        };
        let layout = Layout {
            name: "L".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells: BTreeMap::from([("TOP".to_string(), cell)]),
        };
        let report = run(&layout, &RuleDeck::compile(deck).unwrap()).unwrap();
        assert!(report.violations.is_empty(), "{:?}", report.violations);
    }
}

#[test]
fn erosion_at_the_edge_of_the_coordinate_range_stays_representable() {
    const M: i64 = i64::MAX;
    let report = check(
        &[(1, [M - 100, 0, M - 10, 100])],
        "derive X size A -6\nrule R empty X\n",
    );
    assert_eq!(markers(&report), [[M - 94, 6, M - 16, 94]]);
}
