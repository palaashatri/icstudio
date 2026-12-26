//! `spacing_table` and `min_area` engine behaviour (S4/S5): exact-text
//! deck compilation of the new kinds, stepwise row/column lookup over
//! rectangle pairs (below/at/above both thresholds, wider-wire column
//! selection, diagonal and non-rectangle skips), the generated Sky130
//! met1-shape table end to end, and exact rect/polygon/path areas
//! including the half-DBU² triangle case. All inputs are synthetic.

use std::collections::BTreeMap;

use icstudio_drc::{RuleDeck, RuleKind, run};
use icstudio_project::lefdef::parse_lef;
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

fn polygon_shape(layer: u16, datatype: u16, points: &[(i64, i64)]) -> LayoutShape {
    LayoutShape {
        layer,
        datatype,
        geometry: Geometry::Polygon(points.to_vec()),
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
    let top = cell(name, shapes);
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-9,
        top: name.to_string(),
        cells: BTreeMap::from([(top.name.clone(), top)]),
    }
}

/// Horizontal wires stacked in y: wire A is `run_len x w1` at the origin,
/// wire B is `run_len x w2` with a y-gap of `gap` above it.
fn stacked_layout(name: &str, w1: i64, w2: i64, gap: i64, run_len: i64) -> Layout {
    layout(
        name,
        vec![
            rect_shape(1, 0, 0, 0, run_len, w1),
            rect_shape(1, 0, 0, w1 + gap, run_len, w1 + gap + w2),
        ],
    )
}

/// Vertical wires side by side in x (widths are the x extents).
fn side_by_side_layout(name: &str, w1: i64, w2: i64, gap: i64, run_len: i64) -> Layout {
    layout(
        name,
        vec![
            rect_shape(1, 0, 0, 0, w1, run_len),
            rect_shape(1, 0, w1 + gap, 0, w1 + gap + w2, run_len),
        ],
    )
}

fn table_deck(cells: &[(&str, i64, i64, i64)]) -> RuleDeck {
    let mut text = format!("{}layer\tM1\t1\t0\n", header());
    for (name, run, width, spacing) in cells {
        text.push_str(&format!(
            "rule\t{name}\tspacing_table\tM1\tM1\t{run}\t{width}\t{spacing}\n"
        ));
    }
    RuleDeck::compile(&text).unwrap()
}

fn min_area_deck(value: i64) -> RuleDeck {
    RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\nrule\tA\tmin_area\tM1\t{value}\n",
        header()
    ))
    .unwrap()
}

#[test]
fn synthetic_deck_exact_text_compiles_with_params() {
    let text = format!(
        "{}layer\tM1\t1\t0\n\
         rule\tmet1.SPACE_TABLE.0.1\tspacing_table\tmet1\tmet1\t0\t3000\t280\n\
         rule\tmet1.MINAREA\tmin_area\tmet1\t14400\n",
        header()
    );
    // Layer names in the reference must match the declarations; compile
    // the same text with the declared name M1 instead.
    let text = text.replace("met1", "M1");
    let deck = RuleDeck::compile(&text).unwrap();
    assert_eq!(deck.rules.len(), 2);
    let table = &deck.rules[0];
    assert_eq!(table.name, "M1.SPACE_TABLE.0.1");
    assert_eq!(table.kind, RuleKind::SpacingTable);
    assert_eq!(table.kind.as_str(), "spacing_table");
    assert_eq!(table.layers.len(), 2);
    assert_eq!(table.layers[0].name, "M1");
    assert_eq!(table.params, [0, 3000]);
    assert_eq!(table.value, 280);
    let area = &deck.rules[1];
    assert_eq!(area.name, "M1.MINAREA");
    assert_eq!(area.kind, RuleKind::MinArea);
    assert_eq!(area.kind.as_str(), "min_area");
    assert_eq!(area.layers.len(), 1);
    assert_eq!(area.params, [0, 0]);
    assert_eq!(area.value, 14400);

    // Field counts are exact per kind.
    let short = format!(
        "{}layer\tM1\t1\t0\nrule\tT\tspacing_table\tM1\tM1\t0\t0\n",
        header()
    );
    let error = RuleDeck::compile(&short).unwrap_err();
    assert_eq!(
        error.0,
        "line 3: spacing_table rule must have 8 fields, found 7"
    );
    let long_area = format!(
        "{}layer\tM1\t1\t0\nrule\tA\tmin_area\tM1\tM1\t100\n",
        header()
    );
    let error = RuleDeck::compile(&long_area).unwrap_err();
    assert_eq!(error.0, "line 3: min_area rule must have 5 fields, found 6");
}

#[test]
fn width_column_lookup_below_at_and_above_thresholds() {
    // Row run 0; columns width 0 -> 100, width 1000 -> 200. Run is 5000.
    let deck = table_deck(&[("T0", 0, 0, 100), ("T1", 0, 1000, 200)]);
    // Below the 1000 column (wire width 200): required 100.
    let report = run(&stacked_layout("L", 200, 200, 150, 5000), &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    let report = run(&stacked_layout("L", 200, 200, 99, 5000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "T0");
    assert_eq!(report.violations[0].kind, RuleKind::SpacingTable);
    assert!(
        report.violations[0]
            .message
            .contains("gap 99 DBU is below required 100 DBU"),
        "{}",
        report.violations[0].message
    );
    assert!(
        report.violations[0].message.contains(
            "run 5000 DBU at row threshold 0 DBU, width 200 DBU at column threshold 0 DBU"
        ),
        "{}",
        report.violations[0].message
    );
    // At the 1000 column threshold (wire width 1000): required 200.
    let report = run(&stacked_layout("L", 1000, 1000, 150, 5000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "T1");
    // At exactly the required spacing the pair passes (strictly below).
    let report = run(&stacked_layout("L", 1000, 1000, 200, 5000), &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    // Above the threshold (wire width 3500): still the 1000 column.
    let report = run(&stacked_layout("L", 3500, 3500, 199, 5000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "T1");
    assert!(
        report.violations[0]
            .message
            .contains("gap 199 DBU is below required 200 DBU"),
        "{}",
        report.violations[0].message
    );
    let report = run(&stacked_layout("L", 3500, 3500, 200, 5000), &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn width_below_first_column_uses_first_column() {
    // First column is width 500; a 200-wide wire is below it, so the
    // first column (required 100) applies by the lower-bound choice.
    let deck = table_deck(&[("T0", 0, 500, 100), ("T1", 0, 1000, 200)]);
    let report = run(&stacked_layout("L", 200, 200, 150, 5000), &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    let report = run(&stacked_layout("L", 200, 200, 99, 5000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "T0");
}

#[test]
fn wider_wire_governs_column_selection_max_width() {
    // The met1 widening: required 140 at width 0, 280 at width 3000.
    let deck = table_deck(&[("BASE", 0, 0, 140), ("WIDE", 0, 3000, 280)]);
    // Both wires 200 wide: max width 200 -> base column, gap 200 passes.
    let report = run(&stacked_layout("L", 200, 200, 200, 5000), &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    // One 3500-wide wire: max(200, 3500) = 3500 -> wide column, gap 200
    // is below the required 280 and flags (the interim base cell missed
    // this).
    let report = run(&stacked_layout("L", 200, 3500, 200, 5000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "WIDE");
    assert!(
        report.violations[0].message.contains(
            "gap 200 DBU is below required 280 DBU (cell WIDE: run 5000 DBU at row \
             threshold 0 DBU, width 3500 DBU at column threshold 3000 DBU)"
        ),
        "{}",
        report.violations[0].message
    );
    // Same pair with the wide wire first: identical selection.
    let report = run(&stacked_layout("L", 3500, 200, 200, 5000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "WIDE");
}

#[test]
fn run_row_lookup_below_at_and_above_thresholds() {
    // Rows run 500 -> 100, run 2000 -> 300 (single column width 0).
    let deck = table_deck(&[("R0", 500, 0, 100), ("R1", 2000, 0, 300)]);
    // Below the first row threshold (run 300): first row applies (100).
    let report = run(&stacked_layout("L", 200, 200, 150, 300), &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    let report = run(&stacked_layout("L", 200, 200, 99, 300), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "R0");
    // At the first threshold (run 500) and just below the second (1999):
    // still required 100, so gap 150 passes.
    for run_len in [500, 1999] {
        let report = run(&stacked_layout("L", 200, 200, 150, run_len), &deck).unwrap();
        assert!(
            report.violations.is_empty(),
            "run {run_len}: {:?}",
            report.violations
        );
        let report = run(&stacked_layout("L", 200, 200, 99, run_len), &deck).unwrap();
        assert_eq!(report.violations.len(), 1, "run {run_len}");
        assert_eq!(report.violations[0].rule, "R0", "run {run_len}");
    }
    // At/above the second threshold (run 2000): required 300.
    let report = run(&stacked_layout("L", 200, 200, 299, 2000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "R1");
    assert!(
        report.violations[0].message.contains(
            "gap 299 DBU is below required 300 DBU (cell R1: run 2000 DBU at row \
             threshold 2000 DBU, width 200 DBU at column threshold 0 DBU)"
        ),
        "{}",
        report.violations[0].message
    );
    let report = run(&stacked_layout("L", 200, 200, 300, 2000), &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn two_axis_lookup_selects_one_cell_per_pair() {
    let deck = table_deck(&[
        ("T.0.0", 0, 0, 140),
        ("T.0.1", 0, 3000, 280),
        ("T.1.0", 2500, 0, 170),
        ("T.1.1", 2500, 3000, 340),
    ]);
    // run 5000 (row 2500), width 3500 (col 3000): required 340.
    let report = run(&stacked_layout("L", 3500, 3500, 339, 5000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "T.1.1");
    // run 1000 (row 0), width 3500: required 280; gap 300 passes, 279 flags T.0.1.
    let report = run(&stacked_layout("L", 3500, 3500, 300, 1000), &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    let report = run(&stacked_layout("L", 3500, 3500, 279, 1000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "T.0.1");
    // run 5000, width 200: required 170.
    let report = run(&stacked_layout("L", 200, 200, 169, 5000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "T.1.0");
}

#[test]
fn vertical_wires_use_x_gap_y_run_and_rect_widths() {
    let deck = table_deck(&[("BASE", 0, 0, 140), ("WIDE", 0, 3000, 280)]);
    // Rect widths (x extents) 3500 and 200, x-gap 200, y-run 5000.
    let report = run(&side_by_side_layout("L", 3500, 200, 200, 5000), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].rule, "WIDE");
    assert!(
        report.violations[0].message.contains(
            "gap 200 DBU is below required 280 DBU (cell WIDE: run 5000 DBU at row \
             threshold 0 DBU, width 3500 DBU at column threshold 3000 DBU)"
        ),
        "{}",
        report.violations[0].message
    );
    // Both 200 wide: base column, gap 200 passes.
    let report = run(&side_by_side_layout("L", 200, 200, 200, 5000), &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn diagonal_and_corner_pairs_have_no_run_and_are_skipped() {
    let deck = table_deck(&[("BASE", 0, 0, 140), ("WIDE", 0, 3000, 280)]);
    // Diagonal offset: 200 gaps on both axes, no positive overlap.
    let diagonal = layout(
        "D",
        vec![
            rect_shape(1, 0, 0, 0, 1000, 1000),
            rect_shape(1, 0, 1200, 1200, 2200, 2200),
        ],
    );
    let report = run(&diagonal, &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    // Corner touch at (1000, 1000): zero overlap on both axes.
    let corner = layout(
        "C",
        vec![
            rect_shape(1, 0, 0, 0, 1000, 1000),
            rect_shape(1, 0, 1000, 1000, 2000, 2000),
        ],
    );
    let report = run(&corner, &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn orthogonal_polygon_and_path_pairs_are_checked_while_non_orthogonal_are_skipped() {
    let deck = table_deck(&[("BASE", 0, 0, 140), ("WIDE", 0, 3000, 280)]);
    // Rect wire (height 200) with an orthogonal polygon 100 above it: flags BASE (100 < 140).
    let with_polygon = layout(
        "P",
        vec![
            rect_shape(1, 0, 0, 0, 5000, 200),
            polygon_shape(1, 0, &[(0, 300), (5000, 300), (5000, 500), (0, 500)]),
        ],
    );
    let report = run(&with_polygon, &deck).unwrap();
    assert_eq!(report.violations.len(), 1, "{:?}", report.violations);
    assert_eq!(report.violations[0].rule, "BASE");

    // Same with a horizontal path (width 200, footprint y 300..500).
    let with_path = layout(
        "H",
        vec![
            rect_shape(1, 0, 0, 0, 5000, 200),
            path_shape(1, 0, &[(0, 400), (5000, 400)], 200),
        ],
    );
    let report = run(&with_path, &deck).unwrap();
    assert_eq!(report.violations.len(), 1, "{:?}", report.violations);
    assert_eq!(report.violations[0].rule, "BASE");

    // Non-orthogonal polygon / diagonal path remain skipped cleanly.
    let non_ortho_poly = layout(
        "NP",
        vec![
            rect_shape(1, 0, 0, 0, 5000, 200),
            polygon_shape(1, 0, &[(0, 300), (5000, 300), (2500, 500)]),
        ],
    );
    assert!(run(&non_ortho_poly, &deck).unwrap().violations.is_empty());

    let diagonal_path = layout(
        "DP",
        vec![
            rect_shape(1, 0, 0, 0, 5000, 200),
            path_shape(1, 0, &[(0, 350), (5000, 450)], 200),
        ],
    );
    assert!(run(&diagonal_path, &deck).unwrap().violations.is_empty());
}

#[test]
fn spacing_table_merges_abutting_paths_and_polygons_for_width_and_run() {
    let deck = table_deck(&[
        ("T.0.0", 0, 0, 140),
        ("T.0.1", 0, 3000, 280),
        ("T.1.0", 2500, 0, 170),
        ("T.1.1", 2500, 3000, 340),
    ]);
    // Two abutting 1750-wide paths form a 3500-wide wire (y: 0..3500) facing
    // a 200-wide polygon (y: 3750..3950, gap 250) over run 5000 -> T.1.1 (340).
    let merged_paths = layout(
        "MP",
        vec![
            path_shape(1, 0, &[(0, 875), (5000, 875)], 1750),
            path_shape(1, 0, &[(0, 2625), (5000, 2625)], 1750),
            polygon_shape(1, 0, &[(0, 3750), (5000, 3750), (5000, 3950), (0, 3950)]),
        ],
    );
    let report = run(&merged_paths, &deck).unwrap();
    assert_eq!(report.violations.len(), 1, "{:?}", report.violations);
    assert_eq!(report.violations[0].rule, "T.1.1");
    assert!(
        report.violations[0]
            .message
            .contains("gap 250 DBU is below required 340 DBU"),
        "{}",
        report.violations[0].message
    );

    // An L-bent 200-wide path running parallel to a 200-wide rect at gap 200
    // must NOT use the L-path's 5200 bbox height as wire width: width=200 < 3000
    // -> T.1.0 (170), so gap 200 passes.
    let bent_path = layout(
        "BL",
        vec![
            path_shape(1, 0, &[(0, 0), (5000, 0), (5000, 5000)], 200),
            rect_shape(1, 0, 0, 300, 4000, 500),
        ],
    );
    let report = run(&bent_path, &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn spacing_table_uses_euclidean_gap_when_stepped_corner_is_closer() {
    let deck = table_deck(&[("BASE", 0, 0, 140)]);
    // Wire A has horizontal arm [0,5000]x[0,200] (gap 200 to B=[0,4950]x[400,600])
    // plus a protruding corner [5000,5100]x[0,350]: Euclidean distance to B is
    // sqrt(50^2 + 50^2) = 70.71 < 140 while the facing gap is 200 >= 140.
    let stepped = layout(
        "STEP",
        vec![
            polygon_shape(
                1,
                0,
                &[
                    (0, 0),
                    (5100, 0),
                    (5100, 350),
                    (5000, 350),
                    (5000, 200),
                    (0, 200),
                ],
            ),
            rect_shape(1, 0, 0, 400, 4950, 600),
        ],
    );
    let report = run(&stepped, &deck).unwrap();
    assert_eq!(report.violations.len(), 1, "{:?}", report.violations);
    assert_eq!(report.violations[0].rule, "BASE");
}

#[test]
fn pairs_inside_one_connected_wire_are_skipped() {
    let deck = table_deck(&[("BASE", 0, 0, 500)]);
    // An L-bend of two overlapping rectangles is one connected wire; its
    // own pieces are never spacing_table pairs.
    let layout = layout(
        "L",
        vec![
            rect_shape(1, 0, 0, 0, 5000, 200),
            rect_shape(1, 0, 4800, 0, 5000, 3000),
        ],
    );
    let report = run(&layout, &deck).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn generated_met1_table_flags_wide_wire_at_020_gap_but_passes_narrow() {
    // The real sky130 met1 shape through the LEF generator: cells
    // 0.14 at width 0 and 0.28 at width 3.0.
    let library = parse_lef(
        "LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\n SPACINGTABLE\n\
         PARALLELRUNLENGTH 0\n WIDTH 0 0.14\n WIDTH 3 0.28 ;\nEND met1\n",
    )
    .unwrap();
    let deck_text = library.drc_deck_text(1000).unwrap();
    assert!(
        deck_text.contains("rule\tmet1.SPACE_TABLE.0.0\tspacing_table\tmet1\tmet1\t0\t0\t140\n"),
        "{deck_text}"
    );
    assert!(
        deck_text.contains("rule\tmet1.SPACE_TABLE.0.1\tspacing_table\tmet1\tmet1\t0\t3000\t280\n"),
        "{deck_text}"
    );
    assert!(!deck_text.contains("\tmin_spacing\t"), "{deck_text}");
    let deck = RuleDeck::compile(&deck_text).unwrap();
    assert_eq!(
        deck.rules
            .iter()
            .filter(|rule| rule.kind == RuleKind::SpacingTable)
            .count(),
        2
    );

    // 0.20 um gap (200 DBU) beside 3.5 um-wide wires (height 3500): the
    // wide column requires 280, so 200 flags — the widening the interim
    // base-cell rule missed.
    let wide = run(&stacked_layout("L", 3500, 3500, 200, 5000), &deck).unwrap();
    let table_violations: Vec<_> = wide
        .violations
        .iter()
        .filter(|violation| violation.kind == RuleKind::SpacingTable)
        .collect();
    assert_eq!(table_violations.len(), 1, "{:?}", wide.violations);
    assert_eq!(table_violations[0].rule, "met1.SPACE_TABLE.0.1");
    assert!(
        table_violations[0].message.contains(
            "gap 200 DBU is below required 280 DBU (cell met1.SPACE_TABLE.0.1: \
             run 5000 DBU at row threshold 0 DBU, width 3500 DBU at column \
             threshold 3000 DBU)"
        ),
        "{}",
        table_violations[0].message
    );
    // The same 200 DBU gap beside 0.2 um-wide wires (height 200): base
    // column requires 140, so the pair passes the whole deck.
    let narrow = run(&stacked_layout("L", 200, 200, 200, 5000), &deck).unwrap();
    assert!(narrow.violations.is_empty(), "{:?}", narrow.violations);
    // At gap 139 the narrow pair flags the base cell (139 < 140).
    let base = run(&stacked_layout("L", 200, 200, 139, 5000), &deck).unwrap();
    let table_violations: Vec<_> = base
        .violations
        .iter()
        .filter(|violation| violation.kind == RuleKind::SpacingTable)
        .collect();
    assert_eq!(table_violations.len(), 1, "{:?}", base.violations);
    assert_eq!(table_violations[0].rule, "met1.SPACE_TABLE.0.0");
}

#[test]
fn min_area_rectangle_exact_and_at_threshold() {
    let deck = min_area_deck(14400);
    // 100 x 100 = 10000 < 14400.
    let report = run(&layout("L", vec![rect_shape(1, 0, 0, 0, 100, 100)]), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(report.violations[0].kind, RuleKind::MinArea);
    assert_eq!(
        report.violations[0].marker,
        Rect::new(0, 0, 100, 100).unwrap()
    );
    assert!(
        report.violations[0]
            .message
            .contains("area 10000 DBU^2, below 14400 DBU^2"),
        "{}",
        report.violations[0].message
    );
    // 120 x 120 = 14400 exactly passes; 200 x 100 = 20000 passes.
    for rect in [(0, 0, 120, 120), (0, 0, 200, 100)] {
        let report = run(
            &layout("L", vec![rect_shape(1, 0, rect.0, rect.1, rect.2, rect.3)]),
            &deck,
        )
        .unwrap();
        assert!(
            report.violations.is_empty(),
            "{rect:?}: {:?}",
            report.violations
        );
    }
    // A degenerate zero-area rectangle flags any positive min_area.
    let report = run(&layout("L", vec![rect_shape(1, 0, 5, 5, 5, 100)]), &deck).unwrap();
    assert_eq!(report.violations.len(), 1);
}

#[test]
fn min_area_polygon_shoelace_half_cases_are_exact() {
    // Right triangle legs 1x1: area 1/2 DBU^2 (area2 = 1). min_area 1
    // must flag it (1/2 < 1 exactly; 2*area=1 < 2*min=2), min_area 0 passes.
    let unit_triangle = layout("T", vec![polygon_shape(1, 0, &[(0, 0), (1, 0), (0, 1)])]);
    let report = run(&unit_triangle, &min_area_deck(1)).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert!(
        report.violations[0]
            .message
            .contains("area 1/2 DBU^2, below 1 DBU^2"),
        "{}",
        report.violations[0].message
    );
    let report = run(&unit_triangle, &min_area_deck(0)).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    // Triangle legs 3x1: area 3/2 (area2 = 3). min 2 flags (3 < 4),
    // min 1 passes (3 >= 2).
    let triangle = layout("T", vec![polygon_shape(1, 0, &[(0, 0), (3, 0), (0, 1)])]);
    let report = run(&triangle, &min_area_deck(2)).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert!(
        report.violations[0]
            .message
            .contains("area 3/2 DBU^2, below 2 DBU^2"),
        "{}",
        report.violations[0].message
    );
    let report = run(&triangle, &min_area_deck(1)).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    // 10 x 10 square polygon: area 100.
    let square = layout(
        "S",
        vec![polygon_shape(1, 0, &[(0, 0), (10, 0), (10, 10), (0, 10)])],
    );
    let report = run(&square, &min_area_deck(101)).unwrap();
    assert_eq!(report.violations.len(), 1);
    let report = run(&square, &min_area_deck(100)).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn min_area_path_rational_footprint_checked_irrational_skipped() {
    // Axis-aligned path (0,0)-(100,0), width 10: body 100x10 = 1000
    // plus two 10x10 end caps extending 5 each side beyond the segment
    // ends beyond the body ends... exact footprint area is 1100.
    let axis = layout("P", vec![path_shape(1, 0, &[(0, 0), (100, 0)], 10)]);
    let report = run(&axis, &min_area_deck(1200)).unwrap();
    assert_eq!(report.violations.len(), 1, "{:?}", report.violations);
    assert!(
        report.violations[0]
            .message
            .contains("area 1100 DBU^2, below 1200 DBU^2"),
        "{}",
        report.violations[0].message
    );
    let report = run(&axis, &min_area_deck(1100)).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    // Diagonal path: exact footprint area is irrational, so the shape
    // is skipped (documented bound) even against a huge minimum.
    let diagonal = layout("D", vec![path_shape(1, 0, &[(0, 0), (100, 100)], 10)]);
    let report = run(&diagonal, &min_area_deck(1_000_000)).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
}

#[test]
fn min_area_abutting_rectangles_use_union_area() {
    // Two abutting 60 x 1000 rectangles are one 120 x 1000 wire of
    // union area 120000 (each piece alone is 60000).
    let shapes = vec![
        rect_shape(1, 0, 0, 0, 60, 1000),
        rect_shape(1, 0, 60, 0, 120, 1000),
    ];
    let report = run(&layout("L", shapes.clone()), &min_area_deck(100000)).unwrap();
    assert!(report.violations.is_empty(), "{:?}", report.violations);
    let report = run(&layout("L", shapes), &min_area_deck(130000)).unwrap();
    assert_eq!(report.violations.len(), 1);
    assert_eq!(
        report.violations[0].marker,
        Rect::new(0, 0, 120, 1000).unwrap()
    );
    assert!(
        report.violations[0]
            .message
            .contains("merged region of 2 shape(s) has area 120000 DBU^2, below 130000 DBU^2"),
        "{}",
        report.violations[0].message
    );
}

#[test]
fn new_kinds_round_trip_through_report_json() {
    let deck = RuleDeck::compile(&format!(
        "{}layer\tM1\t1\t0\n\
         rule\tT\tspacing_table\tM1\tM1\t0\t3000\t280\n\
         rule\tA\tmin_area\tM1\t14400\n",
        header()
    ))
    .unwrap();
    // One spacing_table violation (gap 200 < 280 at width 3500) and one
    // min_area violation (the 10 x 10 rect at the far corner).
    let layout = layout(
        "RT",
        vec![
            rect_shape(1, 0, 0, 0, 5000, 3500),
            rect_shape(1, 0, 0, 3700, 5000, 7200),
            rect_shape(1, 0, 10000, 10000, 10010, 10010),
        ],
    );
    let report = run(&layout, &deck).unwrap();
    assert_eq!(report.violations.len(), 2, "{:?}", report.violations);
    let json = report.to_json();
    assert!(json.contains("\"kind\":\"spacing_table\""), "{json}");
    assert!(json.contains("\"kind\":\"min_area\""), "{json}");
    let parsed = icstudio_drc::DrcReport::from_json(&json).unwrap();
    assert_eq!(parsed, report);
}

#[test]
fn min_area_merges_abutting_paths_and_rect_polygon_components() {
    // Two abutting 60 x 1000 paths (centerlines 1000 - 60 = 940 long so end caps
    // land at 0..1000) form a 120 x 1000 wire of union area 120000.
    let paths = vec![
        path_shape(1, 0, &[(30, 30), (970, 30)], 60),
        path_shape(1, 0, &[(30, 90), (970, 90)], 60),
    ];
    assert!(
        run(&layout("MP", paths.clone()), &min_area_deck(120000))
            .unwrap()
            .violations
            .is_empty()
    );
    let report = run(&layout("MP", paths), &min_area_deck(120001)).unwrap();
    assert_eq!(report.violations.len(), 1);

    // A 60 x 1000 rect abutting a 60 x 1000 polygon merges to area 120000.
    let mixed = vec![
        rect_shape(1, 0, 0, 0, 1000, 60),
        polygon_shape(1, 0, &[(0, 60), (1000, 60), (1000, 120), (0, 120)]),
    ];
    assert!(
        run(&layout("MX", mixed.clone()), &min_area_deck(120000))
            .unwrap()
            .violations
            .is_empty()
    );
    let report = run(&layout("MX", mixed), &min_area_deck(120001)).unwrap();
    assert_eq!(report.violations.len(), 1);
}
