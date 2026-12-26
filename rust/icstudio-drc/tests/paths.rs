//! Exact path geometry in the DRC engine: width, spacing, and enclosure are
//! checked over the stroked footprint instead of its bounding box.

use std::collections::BTreeMap;

use icstudio_drc::{RuleDeck, run};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};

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

fn path_shape(layer: u16, datatype: u16, points: &[(i64, i64)], width: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Path {
            points: points.to_vec(),
            width,
        },
    }
}

fn cell(name: &str, shapes: Vec<LayoutShape>) -> LayoutCell {
    LayoutCell {
        labels: Vec::new(),
        name: name.to_string(),
        shapes,
        instances: Vec::new(),
    }
}

fn layout(name: &str, shapes: Vec<LayoutShape>) -> Layout {
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), cell("TOP", shapes))]),
    }
}

fn width_deck(value: i64) -> RuleDeck {
    RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t{value}\n",
        header()
    ))
    .unwrap()
}

fn spacing_deck(value: i64) -> RuleDeck {
    RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t{value}\n",
        header()
    ))
    .unwrap()
}

fn enclosure_deck(value: i64) -> RuleDeck {
    RuleDeck::compile(&format!(
        "{}\
layer\tM1\t1\t0\nlayer\tM2\t2\t0\nrule\tE\tenclosure\tM2\tM1\t{value}\n",
        header()
    ))
    .unwrap()
}

#[test]
fn a_straight_path_behaves_exactly_like_its_rectangle() {
    // Path (0,0)-(50,0) of width 10 is the rectangle (-5,-5)..(55,5); a second
    // rectangle sits 5 DBU to its right.
    let path_layout = layout(
        "PATH",
        vec![
            path_shape(1, 0, &[(0, 0), (50, 0)], 10),
            rect_shape(1, 0, 60, -20, 70, 20),
        ],
    );
    let rect_layout = layout(
        "RECT",
        vec![
            rect_shape(1, 0, -5, -5, 55, 5),
            rect_shape(1, 0, 60, -20, 70, 20),
        ],
    );
    for value in [4, 5, 6] {
        let path_report = run(&path_layout, &spacing_deck(value)).unwrap();
        let rect_report = run(&rect_layout, &spacing_deck(value)).unwrap();
        assert_eq!(
            path_report.violations, rect_report.violations,
            "spacing rule {value}"
        );
    }
}

#[test]
fn path_width_is_the_stroke_width_not_the_bounding_box() {
    // The L path's bounding box is 104 x 104, but the stroke is 4 wide.
    let layout = layout(
        "BENT",
        vec![path_shape(1, 0, &[(0, 0), (100, 0), (100, 100)], 4)],
    );
    assert!(run(&layout, &width_deck(4)).unwrap().violations.is_empty());
    let report = run(&layout, &width_deck(5)).unwrap();
    assert_eq!(report.violations.len(), 1);
    // The marker is the exact integer footprint bounds.
    assert_eq!(
        report.violations[0].marker,
        Rect::new(-2, -2, 102, 102).unwrap()
    );
}

#[test]
fn spacing_to_a_bent_path_is_measured_from_the_footprint_not_the_bbox() {
    // The square [80,90]^2 lies inside the L path's bounding box (a
    // bounding-box spacing test would report distance 0) but its nearest
    // arm is 8 DBU away.
    let layout = layout(
        "DISCRIMINATE",
        vec![
            path_shape(1, 0, &[(0, 0), (100, 0), (100, 100)], 4),
            rect_shape(1, 0, 80, 80, 90, 90),
        ],
    );
    assert!(
        run(&layout, &spacing_deck(5))
            .unwrap()
            .violations
            .is_empty()
    );
    assert_eq!(run(&layout, &spacing_deck(9)).unwrap().violations.len(), 1);
}

#[test]
fn spacing_between_a_path_and_a_rect_uses_the_footprint_edge() {
    // Vertical path x = 0 of width 4: the edge is at x = 2, the rectangle
    // starts at x = 7, so they are 5 apart.
    let layout = layout(
        "EDGE",
        vec![
            path_shape(1, 0, &[(0, 0), (0, 100)], 4),
            rect_shape(1, 0, 7, 0, 9, 10),
        ],
    );
    assert!(
        run(&layout, &spacing_deck(5))
            .unwrap()
            .violations
            .is_empty()
    );
    assert_eq!(run(&layout, &spacing_deck(6)).unwrap().violations.len(), 1);
}

#[test]
fn two_paths_are_spaced_by_their_footprints() {
    // Parallel paths of width 4 with centerlines 10 apart: edges are 6 apart.
    let layout = layout(
        "PAIR",
        vec![
            path_shape(1, 0, &[(0, 0), (100, 0)], 4),
            path_shape(1, 0, &[(0, 10), (100, 10)], 4),
        ],
    );
    assert!(
        run(&layout, &spacing_deck(6))
            .unwrap()
            .violations
            .is_empty()
    );
    assert_eq!(run(&layout, &spacing_deck(7)).unwrap().violations.len(), 1);
}

#[test]
fn enclosure_checks_the_path_footprint() {
    // Outer rectangle [0,0]..[100,100]; the path (10,10)-(90,10) of width 4
    // reaches y = 8 and x = 8, so the boundary margin is exactly 8.
    let layout = layout(
        "ENCLOSE",
        vec![
            rect_shape(2, 0, 0, 0, 100, 100),
            path_shape(1, 0, &[(10, 10), (90, 10)], 4),
        ],
    );
    assert!(
        run(&layout, &enclosure_deck(8))
            .unwrap()
            .violations
            .is_empty()
    );
    let report = run(&layout, &enclosure_deck(9)).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(
        report.violations[0].marker,
        Rect::new(8, 8, 92, 12).unwrap()
    );
}

#[test]
fn path_vertices_are_transformed_through_instances() {
    use icstudio_project::{Instance, Transform};

    let leaf = cell("LEAF", vec![path_shape(1, 0, &[(0, 0), (10, 0)], 2)]);
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: Vec::new(),
        instances: vec![Instance {
            name: "rotated".to_string(),
            cell: "LEAF".to_string(),
            origin: (100, 0),
            transform: Transform::R90,
        }],
    };
    let layout = Layout {
        name: "HIER".to_string(),
        dbu_in_meters: 1e-9,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("LEAF".to_string(), leaf), ("TOP".to_string(), top)]),
    };
    // R90 maps (x,y) to (-y,x): the path becomes (0,0)-(0,10) translated to
    // x = 100, so its footprint is [99,101] x [-1,11].
    let report = run(&layout, &width_deck(3)).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(
        report.violations[0].marker,
        Rect::new(99, -1, 101, 11).unwrap()
    );
}

#[test]
fn two_abutting_narrow_paths_forming_wide_wire_pass_min_width() {
    // Two 60-wide paths abutting along y=30 form a single 120-wide wire, which
    // passes min_width=100 (Issue #18).
    let wide = layout(
        "ABUT_PATHS",
        vec![
            path_shape(1, 0, &[(0, 0), (1000, 0)], 60),
            path_shape(1, 0, &[(0, 60), (1000, 60)], 60),
        ],
    );
    assert!(run(&wide, &width_deck(100)).unwrap().violations.is_empty());

    // Two abutting 40-wide paths form an 80-wide wire, failing W=100.
    let too_narrow = layout(
        "ABUT_NARROW",
        vec![
            path_shape(1, 0, &[(0, 0), (1000, 0)], 40),
            path_shape(1, 0, &[(0, 40), (1000, 40)], 40),
        ],
    );
    assert_eq!(
        run(&too_narrow, &width_deck(100)).unwrap().violations.len(),
        1
    );

    // Odd-width paths (55 + 55 = 110) also merge cleanly under W=100.
    let odd_wide = layout(
        "ABUT_ODD",
        vec![
            path_shape(1, 0, &[(0, 0), (1000, 0)], 55),
            path_shape(1, 0, &[(0, 55), (1000, 55)], 55),
        ],
    );
    assert!(
        run(&odd_wide, &width_deck(100))
            .unwrap()
            .violations
            .is_empty()
    );
    assert_eq!(
        run(&odd_wide, &width_deck(111)).unwrap().violations.len(),
        1
    );
}

#[test]
fn narrow_bent_l_path_fails_min_width() {
    // 60-wide L-path has a 560x560 bounding box, but its arms are 60 wide -> fails W=100.
    let l_path = layout(
        "LPATH_60",
        vec![path_shape(1, 0, &[(0, 0), (500, 0), (500, 500)], 60)],
    );
    let report = run(&l_path, &width_deck(100)).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert!(run(&l_path, &width_deck(60)).unwrap().violations.is_empty());
}

#[test]
fn via_enclosed_by_abutting_paths_passes_enclosure() {
    // Two abutting 50-wide paths form [0..100] x [0..100]; a via [20..80]^2 has
    // 20 DBU margin on all sides even though neither path alone encloses it.
    let enclosed = layout(
        "ENC_PATHS",
        vec![
            path_shape(2, 0, &[(25, 25), (75, 25)], 50),
            path_shape(2, 0, &[(25, 75), (75, 75)], 50),
            rect_shape(1, 0, 20, 20, 80, 80),
        ],
    );
    assert!(
        run(&enclosed, &enclosure_deck(20))
            .unwrap()
            .violations
            .is_empty()
    );
    assert_eq!(
        run(&enclosed, &enclosure_deck(21))
            .unwrap()
            .violations
            .len(),
        1
    );
}
