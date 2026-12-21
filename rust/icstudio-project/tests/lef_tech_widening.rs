//! Synthetic tech-LEF widening tests (S0 tolerance + retention):
//! top-level `SITE` / `VIARULE ... GENERATE` / `PROPERTYDEFINITIONS`
//! record-skips, `TYPE OVERLAP` excluded before layer indexing exactly
//! like `MASTERSLICE`, retained `LAYER` statements (`MINWIDTH`,
//! `SPACINGTABLE`, `MINENCLOSEDAREA`, `ENCLOSURE BELOW`/`ABOVE`), the
//! enumerated skip-recorded `LAYER` statements, `VIA name DEFAULT`
//! round-trip, and the refusals that remain (unknown `LAYER` statements,
//! malformed `SPACINGTABLE`s, bare `ENCLOSURE`, non-default `FOREIGN`).
//! All inputs are small inline synthetic strings shaped like the Sky130
//! tech LEF; no external PDK file is vendored or read.

use icstudio_project::lefdef::{LefLayerType, LefSpacingTable, parse_lef, write_lef};
use icstudio_project::parse_def;
use icstudio_project::router::PreferredDirection;

/// A tech-shaped synthetic file exercising every S0 addition at once, in
/// the order a tech LEF presents them (property definitions, sites,
/// layers with tables/enclosures/antenna statements, default vias and
/// their generate rules).
const TECH_LEF: &str = "\
VERSION 5.7 ;
BUSBITCHARS \"[]\" ;
DIVIDERCHAR \"/\" ;
UNITS
  DATABASE MICRONS 1000 ;
END UNITS
MANUFACTURINGGRID 0.005 ;
PROPERTYDEFINITIONS
  LAYER LEF58_TYPE STRING ;
END PROPERTYDEFINITIONS
SITE unithd
  SYMMETRY Y ;
  CLASS CORE ;
  SIZE 0.46 BY 2.72 ;
END unithd
SITE unithddbl
  CLASS CORE ;
  SIZE 0.46 BY 5.44 ;
END unithddbl
LAYER nwell
  TYPE MASTERSLICE ;
  PROPERTY LEF58_TYPE \"TYPE NWELL ;\" ;
END nwell
LAYER cover
  TYPE OVERLAP ;
END cover
LAYER met1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  PITCH 0.34 ;
  OFFSET 0.17 ;
  MINWIDTH 0.14 ;
  WIDTH 0.14 ;
  SPACINGTABLE
     PARALLELRUNLENGTH 0
     WIDTH 0 0.14
     WIDTH 3 0.28 ;
  MINENCLOSEDAREA 0.14 ;
  AREA 0.083 ;
  THICKNESS 0.35 ;
  EDGECAPACITANCE 40.567E-6 ;
  CAPACITANCE CPERSQDIST 25.7784E-6 ;
  RESISTANCE RPERSQ 0.125 ;
  DCCURRENTDENSITY AVERAGE 2.8 ;
  ACCURRENTDENSITY RMS 6.1 ;
  MAXIMUMDENSITY 70 ;
  DENSITYCHECKWINDOW 700 700 ;
  DENSITYCHECKSTEP 70 ;
  ANTENNAMODEL OXIDE1 ;
  ANTENNADIFFSIDEAREARATIO PWL ( ( 0 400 ) ( 0.0125 400 ) ( 0.0225 2609 ) ( 22.5 11600 ) ) ;
END met1
LAYER via1
  TYPE CUT ;
  WIDTH 0.15 ;
  SPACING 0.17 ;
  ENCLOSURE BELOW 0.055 0.085 ;
  ENCLOSURE ABOVE 0.055 0.085 ;
  RESISTANCE 4.5 ;
  ANTENNADIFFAREARATIO PWL ( ( 0 6 ) ( 0.0125 6 ) ( 0.0225 6.81 ) ( 22.5 816 ) ) ;
  DCCURRENTDENSITY AVERAGE 0.29 ;
END via1
LAYER met2
  TYPE ROUTING ;
  DIRECTION VERTICAL ;
  PITCH 0.46 ;
  WIDTH 0.14 ;
  SPACING 0.18 ;
END met2
VIA M1M2 DEFAULT
  LAYER via1 ;
  RECT -0.075 -0.075 0.075 0.075 ;
  LAYER met1 ;
  RECT -0.16 -0.13 0.16 0.13 ;
  LAYER met2 ;
  RECT -0.13 -0.16 0.13 0.16 ;
END M1M2
VIA CUSTOM1
  LAYER via1 ;
  RECT -0.075 -0.075 0.075 0.075 ;
  LAYER met1 ;
  RECT -0.1 -0.1 0.1 0.1 ;
END CUSTOM1
VIARULE M1M2 GENERATE
  LAYER met1 ;
  ENCLOSURE 0.085 0.055 ;
  LAYER met2 ;
  ENCLOSURE 0.055 0.085 ;
  LAYER via1 ;
  RECT -0.075 -0.075 0.075 0.075 ;
  SPACING 0.32 BY 0.32 ;
END M1M2
END LIBRARY
";

#[test]
fn tech_shaped_file_parses_with_census_in_order() {
    let library = parse_lef(TECH_LEF).expect("synthetic tech LEF parses");
    assert_eq!(
        library.skipped,
        [
            "MANUFACTURINGGRID",
            "PROPERTYDEFINITIONS",
            "SITE",
            "SITE",
            "PROPERTY",
            "OFFSET",
            "AREA",
            "THICKNESS",
            "EDGECAPACITANCE",
            "DCCURRENTDENSITY",
            "ACCURRENTDENSITY",
            "MAXIMUMDENSITY",
            "DENSITYCHECKWINDOW",
            "DENSITYCHECKSTEP",
            "ANTENNAMODEL",
            "ANTENNADIFFSIDEAREARATIO",
            "ANTENNADIFFAREARATIO",
            "DCCURRENTDENSITY",
        ]
    );
    // VIARULE blocks are parsed into the model since S3 (no longer
    // censused as skipped).
    assert_eq!(library.viarules.len(), 1);
    assert_eq!(library.viarules[0].name, "M1M2");
    assert_eq!(library.layers.len(), 5);
    assert_eq!(library.layers[0].layer_type, LefLayerType::Masterslice);
    assert_eq!(library.layers[1].layer_type, LefLayerType::Overlap);
    assert_eq!(library.layers[1].layer_type.as_str(), "OVERLAP");
    assert_eq!(library.vias.len(), 2);
    assert!(library.vias[0].is_default);
    assert!(!library.vias[1].is_default);
    assert!(library.macros.is_empty());
}

#[test]
fn tech_layer_retention_minwidth_spacingtable_minenclosed_enclosure() {
    let library = parse_lef(TECH_LEF).unwrap();
    let met1 = &library.layers[2];
    assert_eq!(met1.name, "met1");
    assert_eq!(met1.min_width, Some(0.14));
    assert_eq!(met1.width, Some(0.14));
    assert_eq!(met1.spacing, None);
    assert_eq!(
        met1.spacing_table,
        Some(LefSpacingTable {
            rows: vec![(0.0, vec![(0.0, 0.14), (3.0, 0.28)])],
        })
    );
    assert_eq!(met1.min_enclosed_area, Some(0.14));
    assert_eq!(met1.enclosure_below, None);
    // CAPACITANCE CPERSQDIST is the retained layer form (see module docs).
    assert_eq!(met1.capacitance_cpersqdist, Some(25.7784E-6));

    let via1 = &library.layers[3];
    assert_eq!(via1.enclosure_below, Some((0.055, 0.085)));
    assert_eq!(via1.enclosure_above, Some((0.055, 0.085)));
}

#[test]
fn tech_file_write_round_trip_drops_skipped_and_keeps_retained() {
    let library = parse_lef(TECH_LEF).unwrap();
    let text = write_lef(&library).unwrap();
    // Skipped kinds are never emitted (existing census contract).
    for gone in [
        "PROPERTYDEFINITIONS",
        "SITE unithd",
        "OFFSET",
        "ANTENNAMODEL",
        "MAXIMUMDENSITY",
        "PROPERTY LEF58_TYPE",
    ] {
        assert!(!text.contains(gone), "{gone} in:\n{text}");
    }
    // Retained statements are emitted, canonically.
    assert!(text.contains("VIARULE M1M2 GENERATE\n"), "{text}");
    assert!(text.contains("  MINWIDTH 0.14 ;\n"), "{text}");
    assert!(
        text.contains("  SPACINGTABLE PARALLELRUNLENGTH 0.0 WIDTH 0.0 0.14 WIDTH 3.0 0.28 ;\n"),
        "{text}"
    );
    assert!(text.contains("  MINENCLOSEDAREA 0.14 ;\n"), "{text}");
    assert!(text.contains("  ENCLOSURE BELOW 0.055 0.085 ;\n"), "{text}");
    assert!(text.contains("  ENCLOSURE ABOVE 0.055 0.085 ;\n"), "{text}");
    assert!(text.contains("VIA M1M2 DEFAULT\n"), "{text}");
    assert!(text.contains("VIA CUSTOM1\n"), "{text}");
    assert!(!text.contains("VIA CUSTOM1 DEFAULT"), "{text}");

    let reparsed = parse_lef(&text).unwrap();
    assert_eq!(reparsed, library);
    assert!(reparsed.skipped.is_empty(), "{:?}", reparsed.skipped);
}

#[test]
fn overlap_excluded_before_indexing_numbering_unchanged() {
    let library = parse_lef(TECH_LEF).unwrap();
    let technology = library.to_technology("tech");
    let pairs: Vec<(&str, u16, u16, &str)> = technology
        .layers
        .iter()
        .map(|layer| {
            (
                layer.name.as_str(),
                layer.gds_layer,
                layer.gds_datatype,
                layer.purpose.as_str(),
            )
        })
        .collect();
    // nwell (MASTERSLICE) and cover (OVERLAP) consume no index.
    assert_eq!(
        pairs,
        [
            ("met1", 1, 0, "drawing"),
            ("via1", 2, 1, "cut"),
            ("met2", 3, 2, "drawing"),
        ]
    );

    // The stack helpers route through the same included-order numbering.
    let stack = [(1, 0), (2, 1), (3, 2), (4, 3)];
    assert_eq!(
        library.widths_for_stack(&stack, 1000),
        [Some(140), None, Some(140), None]
    );
    // met1 spacing comes from a SPACINGTABLE only: the clearance helper
    // reads the base SPACING statement, so met1 stays None here.
    assert_eq!(
        library.clearances_for_stack(&stack, 1000),
        [None, None, Some(180), None]
    );
    assert_eq!(
        library.preferred_directions_for_stack(&stack),
        [
            Some(PreferredDirection::Horizontal),
            None,
            Some(PreferredDirection::Vertical),
            None,
        ]
    );
    let deck = library.drc_deck_text(1000).unwrap();
    assert!(deck.contains("layer\tmet1\t1\t0\n"), "{deck}");
    assert!(deck.contains("layer\tmet2\t3\t2\n"), "{deck}");
    assert!(!deck.contains("cover"), "{deck}");
    assert!(!deck.contains("nwell"), "{deck}");
}

#[test]
fn overlap_insertion_does_not_shift_existing_numbering() {
    const WITHOUT_OVERLAP: &str = "\
LAYER mslice
  TYPE MASTERSLICE ;
END mslice
LAYER m1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  WIDTH 0.1 ;
  SPACING 0.2 ;
END m1
LAYER v1
  TYPE CUT ;
END v1
LAYER m2
  TYPE ROUTING ;
  WIDTH 0.3 ;
END m2
END LIBRARY
";
    // Same file with OVERLAP layers inserted before/between the others.
    const WITH_OVERLAP: &str = "\
LAYER cover0
  TYPE OVERLAP ;
END cover0
LAYER mslice
  TYPE MASTERSLICE ;
END mslice
LAYER m1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  WIDTH 0.1 ;
  SPACING 0.2 ;
END m1
LAYER cover1
  TYPE OVERLAP ;
END cover1
LAYER v1
  TYPE CUT ;
END v1
LAYER m2
  TYPE ROUTING ;
  WIDTH 0.3 ;
END m2
END LIBRARY
";
    let plain = parse_lef(WITHOUT_OVERLAP).unwrap();
    let widened = parse_lef(WITH_OVERLAP).unwrap();
    assert_eq!(
        widened.to_technology("t"),
        plain.to_technology("t"),
        "inserting OVERLAP layers must not renumber included layers"
    );
    let stack = [(1, 0), (2, 1), (3, 2)];
    assert_eq!(
        widened.widths_for_stack(&stack, 1000),
        plain.widths_for_stack(&stack, 1000)
    );
    assert_eq!(
        widened.clearances_for_stack(&stack, 1000),
        plain.clearances_for_stack(&stack, 1000)
    );
    assert_eq!(
        widened.drc_deck_text(1000).unwrap(),
        plain.drc_deck_text(1000).unwrap()
    );
}

#[test]
fn obs_on_overlap_layer_is_refused_at_conversion() {
    let lef = parse_lef(
        "LAYER cover\n TYPE OVERLAP ;\nEND cover\nMACRO M1\n SIZE 1 BY 1 ;\n OBS\n  LAYER cover ;\n  RECT 0 0 1 1 ;\n END\nEND M1\n",
    )
    .unwrap();
    let def = parse_def(
        "DESIGN d ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 1 ;\n - U1 M1 + PLACED ( 0 0 ) N ;\nEND COMPONENTS\nEND DESIGN\n",
    )
    .unwrap();
    let error = def.to_layout(&lef).unwrap_err().to_string();
    assert!(error.contains("layer 'cover'"), "{error}");
    assert!(error.contains("not a routing or cut layer"), "{error}");
}

#[test]
fn spacing_table_sky130_shapes_and_multi_row_round_trip() {
    let one_column = parse_lef(
        "LAYER li1\n TYPE ROUTING ;\n WIDTH 0.17 ;\n SPACINGTABLE\n  PARALLELRUNLENGTH 0\n  WIDTH 0 0.17 ;\nEND li1\n",
    )
    .unwrap();
    assert_eq!(
        one_column.layers[0].spacing_table,
        Some(LefSpacingTable {
            rows: vec![(0.0, vec![(0.0, 0.17)])],
        })
    );

    let multi_row = parse_lef(
        "LAYER m\n TYPE ROUTING ;\n SPACINGTABLE\n  PARALLELRUNLENGTH 0\n  WIDTH 0 0.2\n  WIDTH 1 0.32\n  PARALLELRUNLENGTH 2.5\n  WIDTH 0 0.4 ;\nEND m\n",
    )
    .unwrap();
    assert_eq!(
        multi_row.layers[0].spacing_table,
        Some(LefSpacingTable {
            rows: vec![
                (0.0, vec![(0.0, 0.2), (1.0, 0.32)]),
                (2.5, vec![(0.0, 0.4)]),
            ],
        })
    );
    let text = write_lef(&multi_row).unwrap();
    assert!(
        text.contains(
            "  SPACINGTABLE PARALLELRUNLENGTH 0.0 WIDTH 0.0 0.2 WIDTH 1.0 0.32 \
             PARALLELRUNLENGTH 2.5 WIDTH 0.0 0.4 ;\n"
        ),
        "{text}"
    );
    assert_eq!(parse_lef(&text).unwrap(), multi_row);
}

#[test]
fn malformed_spacing_tables_are_named_refusals() {
    let cases: [(&str, &str); 5] = [
        (
            "LAYER m\n TYPE ROUTING ;\n SPACINGTABLE\n  WIDTH 0 0.2 ;\nEND m\n",
            "before any PARALLELRUNLENGTH",
        ),
        (
            "LAYER m\n TYPE ROUTING ;\n SPACINGTABLE\n  PARALLELRUNLENGTH 0 ;\nEND m\n",
            "no WIDTH pairs",
        ),
        (
            "LAYER m\n TYPE ROUTING ;\n SPACINGTABLE\n  PARALLELRUNLENGTH 0\n  WIDTH 0 0.2\n  BOGUS 1 ;\nEND m\n",
            "unsupported SPACINGTABLE statement 'BOGUS'",
        ),
        (
            "LAYER m\n TYPE ROUTING ;\n SPACINGTABLE\n  PARALLELRUNLENGTH 0\n  WIDTH 0 0.2\nEND m\n",
            "missing ';' before END",
        ),
        (
            "LAYER m\n TYPE ROUTING ;\n SPACINGTABLE ;\nEND m\n",
            "at least one PARALLELRUNLENGTH row",
        ),
    ];
    for (text, needle) in cases {
        let error = parse_lef(text).unwrap_err().to_string();
        assert!(error.contains(needle), "{needle} in: {error}");
        assert!(error.contains("SPACINGTABLE"), "{error}");
    }
}

#[test]
fn minwidth_minenclosed_enclosure_retention_round_trip() {
    let library = parse_lef(
        "LAYER m\n TYPE ROUTING ;\n MINWIDTH 0.22 ;\n MINENCLOSEDAREA 0.19 ;\n ENCLOSURE BELOW 0.01 0.02 ;\n ENCLOSURE ABOVE 0.03 0.04 ;\nEND m\n",
    )
    .unwrap();
    let layer = &library.layers[0];
    assert_eq!(layer.min_width, Some(0.22));
    assert_eq!(layer.min_enclosed_area, Some(0.19));
    assert_eq!(layer.enclosure_below, Some((0.01, 0.02)));
    assert_eq!(layer.enclosure_above, Some((0.03, 0.04)));

    let text = write_lef(&library).unwrap();
    let positions: Vec<usize> = [
        "  MINWIDTH 0.22 ;",
        "  MINENCLOSEDAREA 0.19 ;",
        "  ENCLOSURE BELOW 0.01 0.02 ;",
        "  ENCLOSURE ABOVE 0.03 0.04 ;",
    ]
    .iter()
    .map(|needle| {
        text.find(needle)
            .unwrap_or_else(|| panic!("{needle} in:\n{text}"))
    })
    .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "canonical order in:\n{text}"
    );
    assert_eq!(parse_lef(&text).unwrap(), library);
}

#[test]
fn duplicate_minenclosed_area_identical_tolerated_differing_refused() {
    // The Sky130 hvl tech LEF repeats MINENCLOSEDAREA verbatim per layer.
    let library = parse_lef(
        "LAYER m\n TYPE ROUTING ;\n MINENCLOSEDAREA 0.14 ;\n WIDTH 0.14 ;\n MINENCLOSEDAREA 0.14 ;\nEND m\n",
    )
    .unwrap();
    assert_eq!(library.layers[0].min_enclosed_area, Some(0.14));

    let error = parse_lef(
        "LAYER m\n TYPE ROUTING ;\n MINENCLOSEDAREA 0.14 ;\n MINENCLOSEDAREA 0.2 ;\nEND m\n",
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("duplicate MINENCLOSEDAREA"), "{error}");
    assert!(error.contains("different value"), "{error}");
}

#[test]
fn via_default_round_trip_and_bare_via_named_default() {
    let library = parse_lef(
        "LAYER m\n TYPE ROUTING ;\nEND m\nLAYER v\n TYPE CUT ;\nEND v\n\
         VIA A DEFAULT\n LAYER v ;\n RECT 0 0 1 1 ;\nEND A\n\
         VIA B\n LAYER v ;\n RECT 0 0 1 1 ;\nEND B\n\
         VIA DEFAULT\n LAYER v ;\n RECT 0 0 1 1 ;\nEND DEFAULT\n",
    )
    .unwrap();
    assert!(library.vias[0].is_default);
    assert!(!library.vias[1].is_default);
    // A via actually named DEFAULT, without the flag token.
    assert_eq!(library.vias[2].name, "DEFAULT");
    assert!(!library.vias[2].is_default);

    let text = write_lef(&library).unwrap();
    assert!(text.contains("VIA A DEFAULT\n"), "{text}");
    assert!(text.contains("VIA B\n"), "{text}");
    assert!(!text.contains("VIA B DEFAULT"), "{text}");
    assert!(text.contains("VIA DEFAULT\n"), "{text}");
    assert_eq!(write_lef(&library).unwrap(), text);
    assert_eq!(parse_lef(&text).unwrap(), library);
}

#[test]
fn old_style_library_without_new_fields_serializes_byte_identically() {
    // Golden for a pre-S0-shaped model: no MINWIDTH/SPACINGTABLE/
    // MINENCLOSEDAREA/ENCLOSURE fields set, no VIA DEFAULT. The canonical
    // output must be byte-identical to the pre-widening writer layout.
    let library = parse_lef(
        "VERSION 5.8 ;\nLAYER metal1\n TYPE ROUTING ;\n WIDTH 0.1 ;\n SPACING 0.3 ;\nEND metal1\nLAYER via1\n TYPE CUT ;\nEND via1\nVIA VIA12\n LAYER metal1 ;\n RECT 0 0 1 1 ;\nEND VIA12\nEND LIBRARY\n",
    )
    .unwrap();
    let expected = "VERSION 5.8 ;\n\
BUSBITCHARS \"[]\" ;\n\
DIVIDERCHAR \"/\" ;\n\
UNITS\n  DATABASE MICRONS 1000 ;\nEND UNITS\n\
LAYER metal1\n  TYPE ROUTING ;\n  WIDTH 0.1 ;\n  SPACING 0.3 ;\nEND metal1\n\
LAYER via1\n  TYPE CUT ;\nEND via1\n\
VIA VIA12\n  LAYER metal1 ;\n  RECT 0.0 0.0 1.0 1.0 ;\nEND VIA12\n\
END LIBRARY\n";
    assert_eq!(write_lef(&library).unwrap(), expected);
}

#[test]
fn unknown_layer_statement_and_bare_enclosure_still_refused() {
    let unknown = parse_lef("LAYER m\n TYPE ROUTING ;\n FOOBAR 1 ;\nEND m\n")
        .unwrap_err()
        .to_string();
    assert!(
        unknown.contains("unsupported LEF statement 'FOOBAR'"),
        "{unknown}"
    );
    assert!(unknown.contains("LAYER 'm'"), "{unknown}");

    let bare = parse_lef("LAYER m\n TYPE CUT ;\n ENCLOSURE 0.1 0.2 ;\nEND m\n")
        .unwrap_err()
        .to_string();
    assert!(bare.contains("unsupported ENCLOSURE form"), "{bare}");

    // Enumerated-skip is not a catch-all at top level either.
    let top = parse_lef("NONDEFAULTRULE FOO\nEND FOO\n")
        .unwrap_err()
        .to_string();
    assert!(
        top.contains("unsupported LEF statement/section 'NONDEFAULTRULE'"),
        "{top}"
    );
}

#[test]
fn non_default_foreign_still_refused() {
    let error = parse_lef(
        "LAYER m\n TYPE ROUTING ;\nEND m\nMACRO M1\n SIZE 1 BY 1 ;\n FOREIGN M1 1 0 ;\n OBS\n  LAYER m ;\n  RECT 0 0 1 1 ;\n END\nEND M1\n",
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("unsupported FOREIGN statement"), "{error}");
    assert!(error.contains("non-default"), "{error}");
}

#[test]
fn skipped_top_level_blocks_require_matching_end() {
    let site = parse_lef("SITE a\n SIZE 1 BY 1 ;\nEND b\n")
        .unwrap_err()
        .to_string();
    assert!(site.contains("mismatched END 'b' for SITE 'a'"), "{site}");

    let viarule = parse_lef("VIARULE V1 GENERATE\n LAYER m ;\n")
        .unwrap_err()
        .to_string();
    assert!(viarule.contains("unterminated VIARULE 'V1'"), "{viarule}");

    // END <kind> alias terminators are accepted, mirroring VIA/MACRO.
    // (The VIARULE references a declared layer: parsed VIARULEs are
    // layer-validated at end of parse like VIA/MACRO references.)
    let aliased = parse_lef(
        "LAYER m\n TYPE ROUTING ;\nEND m\nSITE a\n SIZE 1 BY 1 ;\nEND SITE\nVIARULE V1 GENERATE\n LAYER m ;\nEND VIARULE\n",
    )
    .unwrap();
    assert_eq!(aliased.skipped, ["SITE"]);
    assert_eq!(aliased.viarules.len(), 1);
}

#[test]
fn writer_rejects_unreparseable_new_layer_fields() {
    let base = parse_lef("LAYER m\n TYPE ROUTING ;\nEND m\n").unwrap();

    let mut empty_table = base.clone();
    empty_table.layers[0].spacing_table = Some(LefSpacingTable { rows: Vec::new() });
    let error = write_lef(&empty_table).unwrap_err().to_string();
    assert!(error.contains("SPACINGTABLE of LEF layer 'm'"), "{error}");
    assert!(error.contains("no PARALLELRUNLENGTH rows"), "{error}");

    let mut empty_row = base.clone();
    empty_row.layers[0].spacing_table = Some(LefSpacingTable {
        rows: vec![(0.0, Vec::new())],
    });
    let error = write_lef(&empty_row).unwrap_err().to_string();
    assert!(error.contains("no WIDTH pairs"), "{error}");

    let mut negative = base.clone();
    negative.layers[0].min_width = Some(-1.0);
    let error = write_lef(&negative).unwrap_err().to_string();
    assert!(error.contains("MINWIDTH of LEF layer 'm'"), "{error}");

    let mut negative_enclosure = base;
    negative_enclosure.layers[0].enclosure_below = Some((-0.5, 0.0));
    let error = write_lef(&negative_enclosure).unwrap_err().to_string();
    assert!(
        error.contains("ENCLOSURE BELOW of LEF layer 'm'"),
        "{error}"
    );
}
