//! Synthetic generated-DRC-deck tests (T2): `CUT` width/spacing emission,
//! the routing `SPACINGTABLE` base-cell interim rule, plain-`SPACING`
//! precedence over a table, `MINWIDTH`-over-`WIDTH` precedence (one
//! `min_width` per layer), `OVERLAP` exclusion/numbering invariance, and
//! the zero-surviving-rules refusal. All inputs are small inline
//! synthetic strings; no external PDK file is read.

use icstudio_project::lefdef::{LefSpacingTable, parse_lef};

#[test]
fn cut_width_and_spacing_emitted_with_routing_conventions() {
    let library = parse_lef(
        "LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\n SPACING 0.14 ;\nEND met1\n\
         LAYER mcon\n TYPE CUT ;\n WIDTH 0.17 ;\n SPACING 0.19 ;\n\
         ENCLOSURE BELOW 0 0 ;\n ENCLOSURE ABOVE 0.03 0.06 ;\nEND mcon\n",
    )
    .unwrap();
    let deck = library.drc_deck_text(1000).unwrap();
    assert_eq!(
        deck,
        "ICSTUDIO_DRC\t1\n\
         layer\tmet1\t1\t0\n\
         rule\tmet1.WIDTH\tmin_width\tmet1\t140\n\
         rule\tmet1.SPACE\tmin_spacing\tmet1\tmet1\t140\n\
         layer\tmcon\t2\t1\n\
         rule\tmcon.WIDTH\tmin_width\tmcon\t170\n\
         rule\tmcon.SPACE\tmin_spacing\tmcon\tmcon\t190\n"
    );
    // CUT enclosure evidence generates no rule in the deck.
    assert!(!deck.contains("ENCLOSE"), "{deck}");
    assert!(!deck.contains("enclosure"), "{deck}");
}

#[test]
fn routing_scalar_width_and_spacing_unchanged() {
    let library =
        parse_lef("LAYER met1\n TYPE ROUTING ;\n WIDTH 0.20 ;\n SPACING 0.10 ;\nEND met1\n")
            .unwrap();
    assert_eq!(
        library.drc_deck_text(1000).unwrap(),
        "ICSTUDIO_DRC\t1\n\
         layer\tmet1\t1\t0\n\
         rule\tmet1.WIDTH\tmin_width\tmet1\t200\n\
         rule\tmet1.SPACE\tmin_spacing\tmet1\tmet1\t100\n"
    );
}

#[test]
fn spacingtable_without_spacing_emits_base_cell_min_over_all_cells() {
    // Minimum cell is 0.17 in the first row's second column; later rows
    // and columns are all larger, so 170 proves the min ranges over
    // every row x column cell, not just the first cell.
    let library = parse_lef(
        "LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\n SPACINGTABLE\n\
         PARALLELRUNLENGTH 0\n WIDTH 0 0.28\n WIDTH 1 0.17\n\
         PARALLELRUNLENGTH 2.5\n WIDTH 0 0.21\n WIDTH 2 0.34 ;\nEND met1\n",
    )
    .unwrap();
    assert_eq!(
        library.drc_deck_text(1000).unwrap(),
        "ICSTUDIO_DRC\t1\n\
         layer\tmet1\t1\t0\n\
         rule\tmet1.WIDTH\tmin_width\tmet1\t140\n\
         rule\tmet1.SPACE\tmin_spacing\tmet1\tmet1\t170\n"
    );
}

#[test]
fn spacingtable_sky130_met1_shape_base_cell_is_140() {
    // The real sky130-hd met1 shape: WIDTH 0.14, table cells 0.14/0.28.
    let library = parse_lef(
        "LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\n SPACINGTABLE\n\
         PARALLELRUNLENGTH 0\n WIDTH 0 0.14\n WIDTH 3 0.28 ;\nEND met1\n",
    )
    .unwrap();
    let deck = library.drc_deck_text(1000).unwrap();
    assert!(
        deck.contains("rule\tmet1.SPACE\tmin_spacing\tmet1\tmet1\t140\n"),
        "{deck}"
    );
}

#[test]
fn plain_spacing_wins_over_spacingtable() {
    // Scalar SPACING 0.20 wins; the table (base cell 0.14) is ignored
    // and exactly one SPACE rule is emitted.
    let library = parse_lef(
        "LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\n SPACING 0.20 ;\n SPACINGTABLE\n\
         PARALLELRUNLENGTH 0\n WIDTH 0 0.14\n WIDTH 3 0.28 ;\nEND met1\n",
    )
    .unwrap();
    let deck = library.drc_deck_text(1000).unwrap();
    assert_eq!(
        deck,
        "ICSTUDIO_DRC\t1\n\
         layer\tmet1\t1\t0\n\
         rule\tmet1.WIDTH\tmin_width\tmet1\t140\n\
         rule\tmet1.SPACE\tmin_spacing\tmet1\tmet1\t200\n"
    );
    assert_eq!(deck.matches("met1.SPACE").count(), 1, "{deck}");
}

#[test]
fn minwidth_wins_over_width_with_single_rule() {
    let library = parse_lef(
        "LAYER met1\n TYPE ROUTING ;\n MINWIDTH 0.14 ;\n WIDTH 0.20 ;\n SPACING 0.10 ;\nEND met1\n",
    )
    .unwrap();
    let deck = library.drc_deck_text(1000).unwrap();
    assert_eq!(
        deck,
        "ICSTUDIO_DRC\t1\n\
         layer\tmet1\t1\t0\n\
         rule\tmet1.WIDTH\tmin_width\tmet1\t140\n\
         rule\tmet1.SPACE\tmin_spacing\tmet1\tmet1\t100\n"
    );
    assert_eq!(deck.matches("met1.WIDTH").count(), 1, "{deck}");
}

#[test]
fn minwidth_equal_to_width_is_byte_identical_to_width_only() {
    // Sky130 carries MINWIDTH == WIDTH where it carries MINWIDTH at
    // all, so the deck must not change for that shape.
    let with_minwidth = parse_lef(
        "LAYER met1\n TYPE ROUTING ;\n MINWIDTH 0.14 ;\n WIDTH 0.14 ;\n SPACING 0.14 ;\nEND met1\n",
    )
    .unwrap();
    let width_only =
        parse_lef("LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\n SPACING 0.14 ;\nEND met1\n")
            .unwrap();
    assert_eq!(
        with_minwidth.drc_deck_text(1000).unwrap(),
        width_only.drc_deck_text(1000).unwrap()
    );
}

#[test]
fn minwidth_without_width_emits_min_width() {
    let library =
        parse_lef("LAYER via1\n TYPE CUT ;\n MINWIDTH 0.15 ;\n SPACING 0.17 ;\nEND via1\n")
            .unwrap();
    assert_eq!(
        library.drc_deck_text(1000).unwrap(),
        "ICSTUDIO_DRC\t1\n\
         layer\tvia1\t1\t0\n\
         rule\tvia1.WIDTH\tmin_width\tvia1\t150\n\
         rule\tvia1.SPACE\tmin_spacing\tvia1\tvia1\t170\n"
    );
}

#[test]
fn overlap_layer_emits_nothing_and_does_not_renumber() {
    // OVERLAP layers carrying WIDTH/SPACING still emit nothing and are
    // excluded before indexing, so inserting them changes no deck byte.
    let plain = parse_lef(
        "LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\n SPACING 0.14 ;\nEND met1\n\
         LAYER via1\n TYPE CUT ;\n WIDTH 0.15 ;\n SPACING 0.17 ;\nEND via1\n\
         LAYER met2\n TYPE ROUTING ;\n WIDTH 0.3 ;\nEND met2\n",
    )
    .unwrap();
    let widened = parse_lef(
        "LAYER cover0\n TYPE OVERLAP ;\n WIDTH 0.5 ;\n SPACING 0.5 ;\nEND cover0\n\
         LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\n SPACING 0.14 ;\nEND met1\n\
         LAYER cover1\n TYPE OVERLAP ;\n WIDTH 0.6 ;\nEND cover1\n\
         LAYER via1\n TYPE CUT ;\n WIDTH 0.15 ;\n SPACING 0.17 ;\nEND via1\n\
         LAYER met2\n TYPE ROUTING ;\n WIDTH 0.3 ;\nEND met2\n",
    )
    .unwrap();
    let deck = widened.drc_deck_text(1000).unwrap();
    assert_eq!(deck, plain.drc_deck_text(1000).unwrap());
    assert!(!deck.contains("cover"), "{deck}");
    assert!(deck.contains("layer\tmet2\t3\t2\n"), "{deck}");
}

#[test]
fn only_overlap_layers_refuse_with_no_rules_error() {
    let library =
        parse_lef("LAYER cover\n TYPE OVERLAP ;\n WIDTH 0.5 ;\n SPACING 0.5 ;\nEND cover\n")
            .unwrap();
    let error = library.drc_deck_text(1000).unwrap_err().to_string();
    assert!(error.contains("no rules"), "{error}");
}

#[test]
fn empty_spacing_table_is_no_spacing_rule() {
    // Parser/writer invariants refuse empty tables; a hand-built one is
    // generated as no rule (documented generator behaviour).
    for table in [
        LefSpacingTable { rows: vec![] },
        LefSpacingTable {
            rows: vec![(0.0, vec![])],
        },
    ] {
        let mut library =
            parse_lef("LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\nEND met1\n").unwrap();
        library.layers[0].spacing_table = Some(table);
        let deck = library.drc_deck_text(1000).unwrap();
        assert!(!deck.contains(".SPACE"), "{deck}");
        assert!(
            deck.contains("rule\tmet1.WIDTH\tmin_width\tmet1\t140\n"),
            "{deck}"
        );
    }

    // With no WIDTH either, an empty table reaches the zero-rules error.
    let mut library = parse_lef("LAYER met1\n TYPE ROUTING ;\n WIDTH 0.14 ;\nEND met1\n").unwrap();
    library.layers[0].width = None;
    library.layers[0].spacing_table = Some(LefSpacingTable { rows: vec![] });
    let error = library.drc_deck_text(1000).unwrap_err().to_string();
    assert!(error.contains("no rules"), "{error}");
}
