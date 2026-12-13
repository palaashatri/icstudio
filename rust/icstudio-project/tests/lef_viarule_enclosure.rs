//! Synthetic VIARULE-model + enclosure-generation tests (S3): the
//! retained `LefViaRule` model for the `GENERATE` form, canonical writer
//! round-trips, the isotropic-min enclosure collapse in
//! `drc_deck_text`, CUT-layer `ENCLOSURE BELOW`/`ABOVE` adjacency
//! generation, the CUT spacing precedence chain (scalar > table >
//! VIARULE envelope), named refusals, and `merge_tech` carriage. All
//! inputs are small inline synthetic strings shaped like the Sky130
//! tech LEF; no external PDK file is read. The engine-level enclosure
//! violation exercise (under-enclosed flags, at-minimum passes) runs
//! through the CLI harness section 6 in
//! `.project/validation/lef-sky130-attach/`, because this crate cannot
//! depend on the DRC engine crate.

use icstudio_project::lefdef::{
    LefViaRule, parse_lef, parse_lef_without_layer_validation, write_lef,
};

const LAYERS: &str = "\
LAYER met1
  TYPE ROUTING ;
  WIDTH 0.14 ;
  SPACING 0.14 ;
END met1
LAYER via1
  TYPE CUT ;
  WIDTH 0.15 ;
  SPACING 0.17 ;
END via1
LAYER met2
  TYPE ROUTING ;
  WIDTH 0.14 ;
  SPACING 0.14 ;
END met2
";

/// Two swapped-axis variants of the same (met1/met2, via1) pair, in the
/// exact Sky130 GENERATE shape.
const TWO_VARIANTS: &str = "\
VIARULE M1M2_PR GENERATE
  LAYER met1 ;
  ENCLOSURE 0.085 0.055 ;
  LAYER met2 ;
  ENCLOSURE 0.055 0.085 ;
  LAYER via1 ;
  RECT -0.075 -0.075 0.075 0.075 ;
  SPACING 0.32 BY 0.32 ;
END M1M2_PR
VIARULE M1M2_PR_R GENERATE
  LAYER met1 ;
  ENCLOSURE 0.055 0.085 ;
  LAYER met2 ;
  ENCLOSURE 0.085 0.055 ;
  LAYER via1 ;
  RECT -0.075 -0.075 0.075 0.075 ;
  SPACING 0.32 BY 0.36 ;
END M1M2_PR_R
";

#[test]
fn generate_form_parses_into_model_without_census_entry() {
    let library = parse_lef(&format!("{LAYERS}{TWO_VARIANTS}")).unwrap();
    assert_eq!(library.viarules.len(), 2);
    assert!(
        !library.skipped.contains(&"VIARULE".to_string()),
        "parsed VIARULE blocks are retained, not censused: {:?}",
        library.skipped
    );
    let first = &library.viarules[0];
    assert_eq!(first.name, "M1M2_PR");
    assert!(first.generate);
    assert_eq!(first.cut_layer.as_deref(), Some("via1"));
    assert_eq!(first.rects, vec![(-0.075, -0.075, 0.075, 0.075)]);
    assert_eq!(first.spacing_by, Some((0.32, 0.32)));
    assert_eq!(
        first.enclosures,
        vec![
            ("met1".to_string(), 0.085, 0.055),
            ("met2".to_string(), 0.055, 0.085),
        ]
    );
    let second = &library.viarules[1];
    assert_eq!(second.name, "M1M2_PR_R");
    assert_eq!(
        second.enclosures,
        vec![
            ("met1".to_string(), 0.055, 0.085),
            ("met2".to_string(), 0.085, 0.055),
        ]
    );
    assert_eq!(second.spacing_by, Some((0.32, 0.36)));
}

#[test]
fn writer_round_trips_viarules_in_canonical_order() {
    let library = parse_lef(&format!("{LAYERS}{TWO_VARIANTS}")).unwrap();
    let text = write_lef(&library).unwrap();
    assert!(
        text.contains(
            "VIARULE M1M2_PR GENERATE\n\
             \x20 LAYER met1 ;\n\
             \x20 ENCLOSURE 0.085 0.055 ;\n\
             \x20 LAYER met2 ;\n\
             \x20 ENCLOSURE 0.055 0.085 ;\n\
             \x20 LAYER via1 ;\n\
             \x20 RECT -0.075 -0.075 0.075 0.075 ;\n\
             \x20 SPACING 0.32 BY 0.32 ;\n\
             END M1M2_PR\n"
        ),
        "{text}"
    );
    let reparsed = parse_lef(&text).unwrap();
    assert_eq!(reparsed, library);
    assert!(reparsed.skipped.is_empty(), "{:?}", reparsed.skipped);
}

#[test]
fn interleaved_group_order_parses_and_canonicalizes() {
    // Cut group first in the source; the writer emits enclosures first
    // (documented canonical order) and the model re-parses equal.
    let library = parse_lef(&format!(
        "{LAYERS}VIARULE VX GENERATE\n\
         \x20 LAYER via1 ;\n\
         \x20 RECT -0.075 -0.075 0.075 0.075 ;\n\
         \x20 LAYER met1 ;\n\
         \x20 ENCLOSURE 0.085 0.055 ;\n\
         END VX\n"
    ))
    .unwrap();
    assert_eq!(library.viarules[0].cut_layer.as_deref(), Some("via1"));
    assert_eq!(
        library.viarules[0].enclosures,
        vec![("met1".to_string(), 0.085, 0.055)]
    );
    let text = write_lef(&library).unwrap();
    let enclosure_at = text.find("ENCLOSURE 0.085 0.055").unwrap();
    let rect_at = text.find("RECT -0.075").unwrap();
    assert!(enclosure_at < rect_at, "{text}");
    assert_eq!(parse_lef(&text).unwrap(), library);
}

#[test]
fn generator_exact_deck_two_variant_isotropic_min_picks() {
    // Pair margins: min over variants and axes of (0.085, 0.055) == 0.055
    // for both enclosing layers, so both enclosure rules are 55 DBU at
    // 1000 DBU/um (never the 85 of either variant's larger axis). The
    // cut layer's scalar SPACING 0.17 wins over VIARULE spacing, so
    // via1.SPACE stays 170.
    let library = parse_lef(&format!("{LAYERS}{TWO_VARIANTS}")).unwrap();
    assert_eq!(
        library.drc_deck_text(1000).unwrap(),
        "ICSTUDIO_DRC\t1\n\
         layer\tmet1\t1\t0\n\
         rule\tmet1.WIDTH\tmin_width\tmet1\t140\n\
         rule\tmet1.SPACE\tmin_spacing\tmet1\tmet1\t140\n\
         layer\tvia1\t2\t1\n\
         rule\tvia1.WIDTH\tmin_width\tvia1\t150\n\
         rule\tvia1.SPACE\tmin_spacing\tvia1\tvia1\t170\n\
         layer\tmet2\t3\t2\n\
         rule\tmet2.WIDTH\tmin_width\tmet2\t140\n\
         rule\tmet2.SPACE\tmin_spacing\tmet2\tmet2\t140\n\
         rule\tvia1.ENC_met1\tenclosure\tmet1\tvia1\t55\n\
         rule\tvia1.ENC_met2\tenclosure\tmet2\tvia1\t55\n"
    );
}

#[test]
fn no_viarule_no_enclosure_deck_is_byte_identical() {
    // Hard constraint: with no VIARULE data and no CUT enclosure data
    // taking part, generation adds nothing.
    let library = parse_lef(LAYERS).unwrap();
    assert!(library.viarules.is_empty());
    assert_eq!(
        library.drc_deck_text(1000).unwrap(),
        "ICSTUDIO_DRC\t1\n\
         layer\tmet1\t1\t0\n\
         rule\tmet1.WIDTH\tmin_width\tmet1\t140\n\
         rule\tmet1.SPACE\tmin_spacing\tmet1\tmet1\t140\n\
         layer\tvia1\t2\t1\n\
         rule\tvia1.WIDTH\tmin_width\tvia1\t150\n\
         rule\tvia1.SPACE\tmin_spacing\tvia1\tvia1\t170\n\
         layer\tmet2\t3\t2\n\
         rule\tmet2.WIDTH\tmin_width\tmet2\t140\n\
         rule\tmet2.SPACE\tmin_spacing\tmet2\tmet2\t140\n"
    );
    assert!(!write_lef(&library).unwrap().contains("VIARULE"));
}

const CUT_NO_SPACING_LAYERS: &str = "\
LAYER met1
  TYPE ROUTING ;
  WIDTH 0.14 ;
  SPACING 0.14 ;
END met1
LAYER via1
  TYPE CUT ;
  WIDTH 0.15 ;
END via1
LAYER met2
  TYPE ROUTING ;
  WIDTH 0.14 ;
  SPACING 0.14 ;
END met2
";

const CUT_SPACING_VIARULES: &str = "\
VIARULE V1 GENERATE
  LAYER met1 ;
  ENCLOSURE 0.05 0.05 ;
  LAYER via1 ;
  RECT -0.075 -0.075 0.075 0.075 ;
  SPACING 0.36 BY 0.36 ;
END V1
VIARULE V2 GENERATE
  LAYER met1 ;
  ENCLOSURE 0.05 0.05 ;
  LAYER via1 ;
  RECT -0.075 -0.075 0.075 0.075 ;
  SPACING 0.32 BY 0.40 ;
END V2
";

#[test]
fn cut_spacing_from_viarule_envelope_only_without_scalar_or_table() {
    // No scalar, no table: envelope min(0.36, 0.36, 0.32, 0.40) = 320.
    let library = parse_lef(&format!("{CUT_NO_SPACING_LAYERS}{CUT_SPACING_VIARULES}")).unwrap();
    let deck = library.drc_deck_text(1000).unwrap();
    assert!(
        deck.contains("rule\tvia1.SPACE\tmin_spacing\tvia1\tvia1\t320\n"),
        "{deck}"
    );
    assert_eq!(deck.matches("via1.SPACE").count(), 1, "{deck}");

    // Scalar present: scalar wins, VIARULE spacing adds nothing, and
    // there is still exactly one SPACE rule for the layer.
    let with_scalar = parse_lef(&format!(
        "LAYER met1\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\n  SPACING 0.14 ;\nEND met1\n\
         LAYER via1\n  TYPE CUT ;\n  WIDTH 0.15 ;\n  SPACING 0.17 ;\nEND via1\n\
         LAYER met2\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\n  SPACING 0.14 ;\nEND met2\n\
         {CUT_SPACING_VIARULES}"
    ))
    .unwrap();
    let deck = with_scalar.drc_deck_text(1000).unwrap();
    assert!(
        deck.contains("rule\tvia1.SPACE\tmin_spacing\tvia1\tvia1\t170\n"),
        "{deck}"
    );
    assert!(!deck.contains("\t320\n"), "{deck}");
    assert_eq!(deck.matches("via1.SPACE").count(), 1, "{deck}");

    // Table present (but no scalar): the table tier blocks the VIARULE
    // tier, and a CUT table emits no interim rule, so no SPACE at all.
    let with_table = parse_lef(&format!(
        "LAYER met1\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\n  SPACING 0.14 ;\nEND met1\n\
         LAYER via1\n  TYPE CUT ;\n  WIDTH 0.15 ;\n\
         \x20 SPACINGTABLE\n  PARALLELRUNLENGTH 0\n  WIDTH 0 0.20 ;\nEND via1\n\
         LAYER met2\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\n  SPACING 0.14 ;\nEND met2\n\
         {CUT_SPACING_VIARULES}"
    ))
    .unwrap();
    let deck = with_table.drc_deck_text(1000).unwrap();
    assert!(!deck.contains("via1.SPACE"), "{deck}");
}

#[test]
fn cut_layer_enclosure_adjacency_generates_without_viarule() {
    // Included-order adjacency: BELOW -> met1 (previous included,
    // routing), ABOVE -> met2 (next included, routing). Margins are
    // each statement's axis minimum: 40 and 65.
    let library = parse_lef(
        "LAYER met1\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\n  SPACING 0.14 ;\nEND met1\n\
         LAYER via1\n  TYPE CUT ;\n  WIDTH 0.15 ;\n  SPACING 0.17 ;\n\
         \x20 ENCLOSURE BELOW 0.04 0.085 ;\n  ENCLOSURE ABOVE 0.065 0.065 ;\nEND via1\n\
         LAYER met2\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\n  SPACING 0.14 ;\nEND met2\n",
    )
    .unwrap();
    let deck = library.drc_deck_text(1000).unwrap();
    assert!(
        deck.contains("rule\tvia1.ENC_met1\tenclosure\tmet1\tvia1\t40\n"),
        "{deck}"
    );
    assert!(
        deck.contains("rule\tvia1.ENC_met2\tenclosure\tmet2\tvia1\t65\n"),
        "{deck}"
    );
}

#[test]
fn cut_enclosure_at_stack_end_and_zero_margin_generate_nothing() {
    // The T2 shape: mcon is the last included layer, BELOW is 0 0
    // (vacuous) and ABOVE has no next included layer, so the deck is
    // exactly the pre-enclosure-generation deck.
    let library = parse_lef(
        "LAYER met1\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\n  SPACING 0.14 ;\nEND met1\n\
         LAYER mcon\n  TYPE CUT ;\n  WIDTH 0.17 ;\n  SPACING 0.19 ;\n\
         \x20 ENCLOSURE BELOW 0 0 ;\n  ENCLOSURE ABOVE 0.03 0.06 ;\nEND mcon\n",
    )
    .unwrap();
    assert_eq!(
        library.drc_deck_text(1000).unwrap(),
        "ICSTUDIO_DRC\t1\n\
         layer\tmet1\t1\t0\n\
         rule\tmet1.WIDTH\tmin_width\tmet1\t140\n\
         rule\tmet1.SPACE\tmin_spacing\tmet1\tmet1\t140\n\
         layer\tmcon\t2\t1\n\
         rule\tmcon.WIDTH\tmin_width\tmcon\t170\n\
         rule\tmcon.SPACE\tmin_spacing\tmcon\tmcon\t190\n"
    );
}

#[test]
fn cut_enclosure_adjacent_cut_neighbour_is_skipped() {
    // via1 ABOVE neighbours via2 (CUT, not routing) -> skipped; via2
    // BELOW neighbours via1 (CUT) -> skipped. Only met1 -> via1 (40).
    let library = parse_lef(
        "LAYER met1\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\n  SPACING 0.14 ;\nEND met1\n\
         LAYER via1\n  TYPE CUT ;\n  WIDTH 0.15 ;\n  SPACING 0.17 ;\n\
         \x20 ENCLOSURE BELOW 0.04 0.04 ;\n  ENCLOSURE ABOVE 0.05 0.05 ;\nEND via1\n\
         LAYER via2\n  TYPE CUT ;\n  WIDTH 0.15 ;\n  SPACING 0.17 ;\n\
         \x20 ENCLOSURE BELOW 0.06 0.06 ;\nEND via2\n",
    )
    .unwrap();
    let deck = library.drc_deck_text(1000).unwrap();
    assert_eq!(deck.matches("ENC_").count(), 1, "{deck}");
    assert!(
        deck.contains("rule\tvia1.ENC_met1\tenclosure\tmet1\tvia1\t40\n"),
        "{deck}"
    );
}

#[test]
fn enclosure_only_participant_emits_layer_line_and_zero_pair_omitted() {
    // met1 has no WIDTH/SPACING but participates in a surviving
    // enclosure pair, so its layer line is emitted (with no WIDTH or
    // SPACE rule). The met2 pair collapses to 0 and emits nothing.
    let library = parse_lef(
        "LAYER met1\n  TYPE ROUTING ;\nEND met1\n\
         LAYER via1\n  TYPE CUT ;\n  WIDTH 0.15 ;\n  SPACING 0.17 ;\nEND via1\n\
         LAYER met2\n  TYPE ROUTING ;\n  WIDTH 0.14 ;\nEND met2\n\
         VIARULE V1 GENERATE\n\
         \x20 LAYER met1 ;\n  ENCLOSURE 0.05 0.08 ;\n\
         \x20 LAYER met2 ;\n  ENCLOSURE 0 0 ;\n\
         \x20 LAYER via1 ;\n  RECT -0.075 -0.075 0.075 0.075 ;\nEND V1\n",
    )
    .unwrap();
    let deck = library.drc_deck_text(1000).unwrap();
    assert!(
        deck.contains("layer\tmet1\t1\t0\nlayer\tvia1\t2\t1\n"),
        "{deck}"
    );
    assert!(!deck.contains("met1.WIDTH"), "{deck}");
    assert!(
        deck.contains("rule\tvia1.ENC_met1\tenclosure\tmet1\tvia1\t50\n"),
        "{deck}"
    );
    assert!(!deck.contains("ENC_met2"), "{deck}");
}

#[test]
fn viarule_refusals_are_named() {
    let cases: [(&str, &str, &str); 11] = [
        (
            "VIARULE V1\n  LAYER via1 ;\nEND V1\n",
            "expected GENERATE",
            "non-GENERATE form",
        ),
        (
            "VIARULE V1 GENERATE\n  LAYER via1 ;\nEND OTHER\n",
            "mismatched END 'OTHER' for VIARULE 'V1'",
            "mismatched END",
        ),
        (
            "VIARULE V1 GENERATE\n  LAYER via1 ;\n",
            "unterminated VIARULE 'V1'",
            "unterminated",
        ),
        (
            "VIARULE V1 GENERATE\n  WIDTH 0.1 ;\nEND V1\n",
            "unsupported LEF statement 'WIDTH' in VIARULE 'V1'",
            "unknown statement",
        ),
        (
            "VIARULE V1 GENERATE\n  RECT 0 0 1 1 ;\nEND V1\n",
            "RECT in VIARULE 'V1' appears before any LAYER",
            "rect before layer",
        ),
        (
            "VIARULE V1 GENERATE\n  ENCLOSURE 0.05 0.05 ;\nEND V1\n",
            "ENCLOSURE in VIARULE 'V1' appears before any LAYER",
            "enclosure before layer",
        ),
        (
            "VIARULE V1 GENERATE\n  LAYER via1 ;\n  RECT 0 0 1 1 ;\n  SPACING 0.32 ;\nEND V1\n",
            "expected BY in SPACING in VIARULE 'V1'",
            "spacing without BY",
        ),
        (
            "VIARULE V1 GENERATE\n  LAYER via1 ;\n  RECT 0 0 1 1 ;\n  SPACING 0.32 BY 0.32 ;\n  SPACING 0.32 BY 0.32 ;\nEND V1\n",
            "duplicate SPACING statement",
            "duplicate spacing",
        ),
        (
            "VIARULE V1 GENERATE\n  LAYER via1 ;\n  RECT 0 0 1 1 ;\n  LAYER met1 ;\n  RECT 0 0 1 1 ;\nEND V1\n",
            "only a single cut-layer RECT group",
            "two rect layers",
        ),
        (
            "VIARULE V1 GENERATE\nEND V1\nVIARULE V1 GENERATE\nEND V1\n",
            "duplicate LEF viarule 'V1'",
            "duplicate name",
        ),
        (
            "VIARULE V1 GENERATE\n  LAYER ghost ;\n  ENCLOSURE 0.05 0.05 ;\n  LAYER via1 ;\n  RECT 0 0 1 1 ;\nEND V1\n",
            "unknown layer 'ghost' in VIARULE 'V1'",
            "unknown enclosure layer",
        ),
    ];
    for (body, needle, label) in cases {
        let error = parse_lef(&format!("{LAYERS}{body}"))
            .unwrap_err()
            .to_string();
        assert!(error.contains(needle), "{label}: {needle} in: {error}");
    }
}

#[test]
fn merge_tech_carries_viarules_and_refuses_duplicates() {
    let tech = parse_lef(&format!("{LAYERS}{TWO_VARIANTS}")).unwrap();
    let mac = parse_lef_without_layer_validation("MACRO M1\n  SIZE 1 BY 1 ;\nEND M1\n").unwrap();
    let merged = mac.merge_tech(tech).unwrap();
    assert_eq!(merged.viarules.len(), 2);
    assert_eq!(merged.viarules[0].name, "M1M2_PR");
    assert_eq!(merged.layers.len(), 3);
    assert_eq!(merged.macros.len(), 1);
    assert!(
        write_lef(&merged)
            .unwrap()
            .contains("VIARULE M1M2_PR GENERATE")
    );

    let tech = parse_lef(&format!("{LAYERS}{TWO_VARIANTS}")).unwrap();
    let mac =
        parse_lef_without_layer_validation(&format!("{TWO_VARIANTS}MACRO M1\nEND M1\n")).unwrap();
    let error = mac.merge_tech(tech).unwrap_err().to_string();
    assert!(
        error.contains("duplicate viarule 'M1M2_PR' declared in both"),
        "{error}"
    );
}

#[test]
fn writer_refuses_unreparseable_hand_built_viarules() {
    let base = parse_lef(LAYERS).unwrap();
    let make = |viarule: LefViaRule| {
        let mut library = base.clone();
        library.viarules = vec![viarule];
        write_lef(&library).unwrap_err().to_string()
    };
    let good = LefViaRule {
        name: "V1".to_string(),
        generate: true,
        cut_layer: Some("via1".to_string()),
        rects: vec![(-0.075, -0.075, 0.075, 0.075)],
        spacing_by: Some((0.32, 0.32)),
        enclosures: vec![("met1".to_string(), 0.055, 0.085)],
    };

    let mut no_generate = good.clone();
    no_generate.generate = false;
    assert!(make(no_generate).contains("without GENERATE"));

    let mut no_rects = good.clone();
    no_rects.rects = Vec::new();
    assert!(make(no_rects).contains("but no RECT"));

    let mut no_cut = good.clone();
    no_cut.cut_layer = None;
    assert!(make(no_cut).contains("but no cut layer"));

    let mut ghost = good.clone();
    ghost.enclosures = vec![("ghost".to_string(), 0.05, 0.05)];
    let error = make(ghost);
    assert!(error.contains("unknown layer 'ghost'"), "{error}");
    assert!(error.contains("VIARULE 'V1'"), "{error}");

    let mut negative = good.clone();
    negative.spacing_by = Some((-0.32, 0.32));
    let error = make(negative);
    assert!(error.contains("SPACING of LEF VIARULE 'V1'"), "{error}");
    assert!(error.contains("non-negative"), "{error}");
}
