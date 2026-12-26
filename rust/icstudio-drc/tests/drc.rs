//! Engine behaviour: clean layouts, seeded width/spacing/enclosure violations,
//! hierarchy flattening through transformed instances, and bounded geometry.

use std::collections::BTreeMap;

use icstudio_drc::{RuleDeck, RuleKind, run};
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

#[test]
fn clean_layout_passes() {
    let layout = layout(
        "CLEAN",
        "TOP",
        vec![cell("TOP", vec![rect_shape(1, 0, 0, 0, 100, 100)], vec![])],
    );
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t10\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.layout, "CLEAN");
    assert!(report.violations.is_empty());
    assert_eq!(report.checked_rules, 1);
    assert_eq!(report.checked_shapes, 1);
    assert!(report.to_json().contains("\"violations\":[]"));
}

#[test]
fn min_width_violation_carries_the_shape_marker() {
    let layout = layout(
        "THIN",
        "TOP",
        vec![cell("TOP", vec![rect_shape(1, 0, 0, 0, 5, 100)], vec![])],
    );
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t10\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    let violation = &report.violations[0];
    assert_eq!(violation.rule, "W");
    assert_eq!(violation.kind, RuleKind::MinWidth);
    assert_eq!(violation.marker, Rect::new(0, 0, 5, 100).unwrap());
    assert_eq!(violation.cell, "TOP");
    assert_eq!(violation.layers[0].name, "M1");
    assert!(violation.message.contains("min_width"));
}

#[test]
fn spacing_violation_within_a_cell_uses_the_expanded_intersection() {
    let layout = layout(
        "INTRA",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 10, 10),
                rect_shape(1, 0, 15, 0, 25, 10),
            ],
            vec![],
        )],
    );
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t10\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].kind, RuleKind::MinSpacing);
    // Expanded first shape (-10,-10)..(20,20) intersected with the second.
    assert_eq!(
        report.violations[0].marker,
        Rect::new(15, 0, 20, 10).unwrap()
    );
    assert_eq!(report.violations[0].cell, "TOP");
}

#[test]
fn spacing_violation_across_cells_goes_through_an_instance_transform() {
    let leaf = cell("LEAF", vec![rect_shape(1, 0, 0, 0, 10, 10)], vec![]);
    let top = cell(
        "TOP",
        vec![],
        vec![
            Instance {
                name: "first".to_string(),
                cell: "LEAF".to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            },
            Instance {
                name: "second".to_string(),
                cell: "LEAF".to_string(),
                origin: (15, 0),
                transform: Transform::R0,
            },
        ],
    );
    let layout = layout("INTER", "TOP", vec![leaf, top]);
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t10\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.checked_shapes, 2);
    assert_eq!(report.violations.len(), 1);
    assert_eq!(
        report.violations[0].marker,
        Rect::new(15, 0, 20, 10).unwrap()
    );
    assert_eq!(report.violations[0].cell, "LEAF");
}

#[test]
fn spacing_is_skipped_when_either_axis_gap_reaches_the_value() {
    let layout = layout(
        "CORNER",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 10, 10),
                // 15 away in X (>= 10) but only 5 away in Y.
                rect_shape(1, 0, 25, 15, 35, 25),
            ],
            vec![],
        )],
    );
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t10\n",
        header()
    ))
    .unwrap();
    assert!(run(&layout, &deck).unwrap().violations.is_empty());

    // Pulling the second shape inside the X window makes the pair violate.
    let mut layout = layout;
    layout.cells.get_mut("TOP").unwrap().shapes[1] = rect_shape(1, 0, 15, 15, 25, 25);
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(
        report.violations[0].marker,
        Rect::new(15, 15, 20, 20).unwrap()
    );
}

#[test]
fn spacing_applies_to_two_different_layers() {
    let layout = layout(
        "MIXED",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 10, 10),
                rect_shape(2, 5, 12, 0, 20, 10),
            ],
            vec![],
        )],
    );
    let deck = RuleDeck::compile(&format!(
        "{}\
layer\tM1\t1\t0\nlayer\tM2\t2\t5\nrule\tS\tmin_spacing\tM1\tM2\t5\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].layers[0].name, "M1");
    assert_eq!(report.violations[0].layers[1].name, "M2");
}

#[test]
fn enclosure_requires_the_margin_on_every_side() {
    let make = || {
        layout(
            "ENC",
            "TOP",
            vec![cell(
                "TOP",
                vec![
                    rect_shape(2, 0, 0, 0, 100, 100),
                    rect_shape(1, 0, 10, 10, 90, 90),
                ],
                vec![],
            )],
        )
    };
    let deck = |value: i64| {
        RuleDeck::compile(&format!(
            "{}layer\tM1\t1\t0\nlayer\tM2\t2\t0\nrule\tE\tenclosure\tM2\tM1\t{value}\n",
            header()
        ))
        .unwrap()
    };
    // Exactly 10 DBU of margin on each side satisfies a 10 DBU rule.
    assert!(run(&make(), &deck(10)).unwrap().violations.is_empty());
    let report = run(&make(), &deck(20)).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].kind, RuleKind::Enclosure);
    assert_eq!(
        report.violations[0].marker,
        Rect::new(10, 10, 90, 90).unwrap()
    );
}

#[test]
fn hierarchy_flattening_applies_rotations_and_mirrors() {
    let leaf = cell("LEAF", vec![rect_shape(1, 0, 0, 0, 5, 100)], vec![]);
    let place = |name: &str, origin, transform| Instance {
        name: name.to_string(),
        cell: "LEAF".to_string(),
        origin,
        transform,
    };
    let top = cell(
        "TOP",
        vec![],
        vec![
            place("rotated", (10, 20), Transform::R90),
            place("mirrored", (0, 0), Transform::MX),
            place("rotated_mirror", (100, 0), Transform::MXR90),
            place("other_mirror", (0, 200), Transform::MYR90),
        ],
    );
    let layout = layout("HIER", "TOP", vec![leaf, top]);
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t10\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.checked_shapes, 4);
    assert_eq!(report.violations.len(), 4);
    let markers: Vec<Rect> = report
        .violations
        .iter()
        .map(|violation| violation.marker)
        .collect();
    assert_eq!(
        markers,
        [
            Rect::new(-100, 195, 0, 200).unwrap(), // MYR90
            Rect::new(-90, 20, 10, 25).unwrap(),   // R90
            Rect::new(0, -100, 5, 0).unwrap(),     // MX
            Rect::new(100, 0, 200, 5).unwrap(),    // MXR90
        ]
    );
}

#[test]
fn paths_are_checked_by_their_exact_footprint() {
    let path = LayoutShape {
        layer: 1,
        datatype: 0,
        geometry: Geometry::Path {
            points: vec![(0, 0), (0, 100)],
            width: 4,
        },
    };
    let layout = layout("PATH", "TOP", vec![cell("TOP", vec![path], vec![])]);
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t10\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    // The 4-DBU stroke violates a 10-DBU width; the marker is the exact
    // integer footprint bounds of the vertical path.
    assert_eq!(
        report.violations[0].marker,
        Rect::new(-2, -2, 2, 102).unwrap()
    );
}

#[test]
fn invalid_layouts_are_rejected() {
    let layout = layout(
        "BROKEN",
        "TOP",
        vec![cell(
            "TOP",
            vec![],
            vec![Instance {
                name: "ghost".to_string(),
                cell: "MISSING".to_string(),
                origin: (0, 0),
                transform: Transform::R0,
            }],
        )],
    );
    let deck = RuleDeck::compile(header()).unwrap();
    let error = run(&layout, &deck).unwrap_err();
    assert!(error.0.contains("invalid layout"), "{error}");
    assert!(error.0.contains("MISSING"), "{error}");
}

#[test]
fn report_json_round_trips_through_the_public_reader() {
    let layout = layout(
        "ROUND",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 5, 100),
                rect_shape(1, 0, 15, 0, 25, 100),
            ],
            vec![],
        )],
    );
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t10\nrule\tS\tmin_spacing\tM1\tM1\t20\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.violations.len(), 2);
    let parsed = icstudio_drc::DrcReport::from_json(&report.to_json()).unwrap();
    assert_eq!(parsed, report);
    // The reader is a strict inverse: a missing field is named in the error.
    let broken = "{\"layout\":\"ROUND\",\"violations\":[],\"checkedRules\":2}";
    let error = icstudio_drc::DrcReport::from_json(broken).unwrap_err();
    assert!(error.0.contains("checkedShapes"), "{error}");
    let error = icstudio_drc::DrcReport::from_json("not json").unwrap_err();
    assert!(error.0.contains("invalid DRC report JSON"), "{error}");
}

#[test]
fn overlapping_same_layer_pieces_are_one_wire() {
    // Issue #17: an L-bend drawn as two overlapping rectangles used to be
    // reported as a spacing violation against itself.
    let layout = layout(
        "LBEND",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 1000, 200),
                rect_shape(1, 0, 800, 0, 1000, 1000),
            ],
            vec![],
        )],
    );
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t100\nrule\tS\tmin_spacing\tM1\tM1\t100\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn abutting_same_layer_pieces_merge_before_width_and_spacing() {
    // Issue #17: two abutting 60-DBU rectangles form one 120-DBU wire.
    let layout = layout(
        "ABUT",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 60, 1000),
                rect_shape(1, 0, 60, 0, 120, 1000),
            ],
            vec![],
        )],
    );
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t100\nrule\tS\tmin_spacing\tM1\tM1\t100\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn a_via_enclosed_by_two_abutting_metal_pieces_is_enclosed() {
    // Issue #17: neither metal rectangle encloses the via alone, the union does.
    let layout = layout(
        "ENC-UNION",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 50, 100),
                rect_shape(1, 0, 50, 0, 100, 100),
                rect_shape(2, 0, 20, 20, 80, 80),
            ],
            vec![],
        )],
    );
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nlayer\tVIA\t2\t0\nrule\tE\tenclosure\tM1\tVIA\t10\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn separate_pieces_are_still_checked_for_spacing() {
    // The merge must not hide a real spacing rule between distinct polygons.
    let layout = layout(
        "SPACE",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 100, 100),
                rect_shape(1, 0, 150, 0, 250, 100),
            ],
            vec![],
        )],
    );
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t100\n",
        header()
    ))
    .unwrap();
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.violations.len(), 1, "{:?}", report.violations);
    assert_eq!(report.violations[0].kind, RuleKind::MinSpacing);
}

#[test]
fn degenerate_rectangles_report_zero_width_without_panicking() {
    // A zero-width or zero-height shape used to panic the union sweep with
    // "a union boundary has at least one edge" (issue #17 review).
    for rect in [
        Rect::new(10, 0, 10, 100).unwrap(),
        Rect::new(0, 10, 100, 10).unwrap(),
        Rect::new(5, 5, 5, 5).unwrap(),
    ] {
        let layout = layout(
            "DEGENERATE",
            "TOP",
            vec![cell(
                "TOP",
                vec![LayoutShape {
                    layer: 1,
                    datatype: 0,
                    geometry: Geometry::Rectangle(rect),
                }],
                vec![],
            )],
        );
        let deck = RuleDeck::compile(&format!(
            "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t100\n",
            header()
        ))
        .unwrap();
        let report = run(&layout, &deck).expect("degenerate geometry is handled");
        assert_eq!(report.violations.len(), 1, "{rect:?}");
        assert_eq!(report.violations[0].kind, RuleKind::MinWidth);
        // A zero-value rule cannot be violated by a zero-width shape.
        let zero = RuleDeck::compile(&format!(
            "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t0\n",
            header()
        ))
        .unwrap();
        assert!(run(&layout, &zero).unwrap().violations.is_empty());
    }
}

#[test]
fn enclosure_of_a_degenerate_via_is_not_vacuously_true() {
    // A zero-area via outside the metal must not pass just because there is
    // no area to sweep (issue #17 review).
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nlayer\tVIA\t2\t0\nrule\tE\tenclosure\tM1\tVIA\t10\n",
        header()
    ))
    .unwrap();
    let covered = layout(
        "VIA-COVERED",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 100, 100),
                rect_shape(2, 0, 50, 50, 50, 60),
            ],
            vec![],
        )],
    );
    assert!(
        run(&covered, &deck).unwrap().violations.is_empty(),
        "a via segment inside the metal is enclosed"
    );
    let outside = layout(
        "VIA-OUTSIDE",
        "TOP",
        vec![cell(
            "TOP",
            vec![
                rect_shape(1, 0, 0, 0, 100, 100),
                rect_shape(2, 0, 150, 50, 150, 60),
            ],
            vec![],
        )],
    );
    assert_eq!(
        run(&outside, &deck).unwrap().violations.len(),
        1,
        "a via segment outside the metal must be reported"
    );
}

#[test]
fn corner_touching_polygons_pinch_only_at_a_positive_width() {
    let square = |x: i64| LayoutShape {
        layer: 1,
        datatype: 0,
        geometry: Geometry::Polygon(vec![(x, x), (x + 10, x), (x + 10, x + 10), (x, x + 10)]),
    };
    let layout = layout(
        "PINCH",
        "TOP",
        vec![cell("TOP", vec![square(0), square(10)], vec![])],
    );
    let violations = |width: u32| {
        let deck = RuleDeck::compile(&format!(
            "{}layer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t{width}\n",
            header()
        ))
        .unwrap();
        run(&layout, &deck).unwrap().violations.len()
    };
    assert_eq!(violations(0), 0);
    assert_eq!(violations(5), 1);
}

#[test]
fn a_gap_between_level_arm_ends_of_one_piece_is_a_notch() {
    let shapes = vec![
        rect_shape(1, 0, 0, 0, 500, 100),
        rect_shape(1, 0, 0, 100, 100, 300),
        rect_shape(1, 0, 400, 100, 500, 500),
        rect_shape(1, 0, 100, 320, 400, 500),
    ];
    let layout = layout("ARMS", "TOP", vec![cell("TOP", shapes, vec![])]);
    let violations = |spacing: u32| {
        let deck = RuleDeck::compile(&format!(
            "{}layer\tM1\t1\t0\nrule\tS\tmin_spacing\tM1\tM1\t{spacing}\n",
            header()
        ))
        .unwrap();
        run(&layout, &deck).unwrap().violations.len()
    };
    assert_eq!(violations(20), 0);
    assert!(violations(21) > 0);
}
