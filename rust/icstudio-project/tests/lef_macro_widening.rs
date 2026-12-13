//! Synthetic macro-LEF widening tests: default-form `FOREIGN` is skipped
//! and censused, non-default `FOREIGN` and macro `EEQ` stay named refusals,
//! and the canonical writer drops skipped statements. `PIN`/`POLYGON` are
//! covered by `lef_pin_model.rs` (they are retained, not refused). All
//! inputs are small inline synthetic strings; no external PDK file is
//! vendored or read.

use icstudio_project::{parse_lef, write_lef};

/// A macro LEF in the existing subset, with a default-form `FOREIGN` line
/// shaped like the ones macro libraries emit (`FOREIGN <macro name> ;`),
/// plus a `SYMMETRY` skip so census order is observable.
const MACRO_WITH_FOREIGN: &str = "\
VERSION 5.8 ;
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.1 ;
END metal1
MACRO INVX1
  CLASS CORE ;
  FOREIGN INVX1 ;
  ORIGIN 0.0 0.0 ;
  SIZE 1.25 BY 2.5 ;
  SYMMETRY X Y ;
  SITE core ;
  OBS
    LAYER metal1 ;
      RECT 0.1 0.1 0.9 0.3 ;
  END
END INVX1
END LIBRARY
";

#[test]
fn default_foreign_parses_and_is_censused_without_changing_geometry() {
    let library = parse_lef(MACRO_WITH_FOREIGN).expect("default FOREIGN accepted");
    assert_eq!(library.skipped, ["FOREIGN", "SYMMETRY"]);
    assert_eq!(library.layers.len(), 1);
    assert_eq!(library.macros.len(), 1);
    let mac = &library.macros[0];
    assert_eq!(mac.name, "INVX1");
    assert_eq!(mac.class.as_deref(), Some("CORE"));
    assert_eq!(mac.size, Some((1.25, 2.5)));
    assert_eq!(mac.origin, (0.0, 0.0));
    assert_eq!(mac.site.as_deref(), Some("core"));
    assert_eq!(mac.obs.len(), 1);
    assert_eq!(mac.obs[0].layer, "metal1");
    assert_eq!(mac.obs[0].rect, (0.1, 0.1, 0.9, 0.3));
}

#[test]
fn default_foreign_explicit_zero_point_and_north_orientation_parse() {
    for foreign in [
        "FOREIGN INVX1 0 0 ;",
        "FOREIGN INVX1 0.0 0.0 N ;",
        "FOREIGN INVX1 ( 0 0 ) N ;",
        "FOREIGN some_other_cell ;",
    ] {
        let text = MACRO_WITH_FOREIGN.replace("FOREIGN INVX1 ;", foreign);
        let library = parse_lef(&text).unwrap_or_else(|e| panic!("{foreign}: {e}"));
        assert_eq!(library.skipped[0], "FOREIGN", "{foreign}");
        assert_eq!(library.macros[0].obs[0].rect, (0.1, 0.1, 0.9, 0.3));
    }
}

#[test]
fn repeated_default_foreign_statements_are_each_censused() {
    let text = MACRO_WITH_FOREIGN.replace(
        "FOREIGN INVX1 ;",
        "FOREIGN INVX1 ;\n  FOREIGN INVX1 0 0 N ;",
    );
    let library = parse_lef(&text).expect("repeated FOREIGN accepted");
    assert_eq!(library.skipped, ["FOREIGN", "FOREIGN", "SYMMETRY"]);
}

#[test]
fn non_default_foreign_is_a_named_refusal_not_a_silent_drop() {
    for foreign in [
        "FOREIGN INVX1 -2 -3 ;",
        "FOREIGN INVX1 2 3 ;",
        "FOREIGN INVX1 0 0 S ;",
        "FOREIGN INVX1 ( 0 1 ) N ;",
    ] {
        let text = MACRO_WITH_FOREIGN.replace("FOREIGN INVX1 ;", foreign);
        let error = parse_lef(&text).unwrap_err().to_string();
        assert!(
            error.contains("unsupported FOREIGN statement")
                && error.contains("non-default")
                && error.contains("MACRO 'INVX1'"),
            "{foreign}: {error}"
        );
    }
}

#[test]
fn malformed_foreign_is_a_named_refusal() {
    let missing_name = MACRO_WITH_FOREIGN.replace("FOREIGN INVX1 ;", "FOREIGN ;");
    let error = parse_lef(&missing_name).unwrap_err().to_string();
    assert!(
        error.contains("expected foreign cell name after FOREIGN"),
        "{error}"
    );

    let bad_orientation =
        MACRO_WITH_FOREIGN.replace("FOREIGN INVX1 ;", "FOREIGN INVX1 0 0 SIDEWAYS ;");
    let error = parse_lef(&bad_orientation).unwrap_err().to_string();
    assert!(
        error.contains("unsupported FOREIGN orientation 'SIDEWAYS'"),
        "{error}"
    );
}

#[test]
fn canonical_writer_drops_skipped_foreign_and_reparse_is_equal() {
    let library = parse_lef(MACRO_WITH_FOREIGN).unwrap();
    let text = write_lef(&library).unwrap();
    assert!(!text.contains("FOREIGN"), "{text}");
    assert!(!text.contains("SYMMETRY"), "{text}");
    let reparsed = parse_lef(&text).unwrap();
    assert!(reparsed.skipped.is_empty(), "{text}");
    // The census is parse provenance, excluded from equality.
    assert_eq!(reparsed, library);
    assert_eq!(reparsed.macros[0].obs[0].rect, (0.1, 0.1, 0.9, 0.3));
}

#[test]
fn pin_in_macro_is_retained_not_refused() {
    // The pin/port model lives in lef_pin_model.rs; this pins the basic
    // shape here so the FOREIGN fixture stays meaningful end to end.
    let text = MACRO_WITH_FOREIGN.replace(
        "  OBS\n",
        "  PIN A\n    DIRECTION INPUT ;\n    PORT\n      LAYER metal1 ;\n        RECT 0 0 0.1 0.1 ;\n    END\n  END A\n  OBS\n",
    );
    let library = parse_lef(&text).expect("PIN retained");
    let pin = &library.macros[0].pins[0];
    assert_eq!(pin.name, "A");
    assert_eq!(pin.direction.as_deref(), Some("INPUT"));
    assert_eq!(pin.ports.len(), 1);
    assert_eq!(pin.ports[0].shapes.len(), 1);
}

#[test]
fn polygon_in_obs_is_retained_not_refused() {
    let text = MACRO_WITH_FOREIGN.replace(
        "      RECT 0.1 0.1 0.9 0.3 ;",
        "      POLYGON 0.1 0.1 0.9 0.1 0.9 0.3 ;",
    );
    let library = parse_lef(&text).expect("POLYGON in OBS retained");
    assert!(library.macros[0].obs.is_empty());
    assert_eq!(library.macros[0].obs_polygons.len(), 1);
    assert_eq!(library.macros[0].obs_polygons[0].layer, "metal1");
    assert_eq!(
        library.macros[0].obs_polygons[0].points,
        [(0.1, 0.1), (0.9, 0.1), (0.9, 0.3)]
    );
}

#[test]
fn macro_eeq_stays_a_named_refusal() {
    // EEQ asserts pin-for-pin electrical equivalence with another macro;
    // that is connectivity semantics this subset does not model.
    let text = MACRO_WITH_FOREIGN.replace("  ORIGIN", "  EEQ INVX1 ;\n  ORIGIN");
    let error = parse_lef(&text).unwrap_err().to_string();
    assert!(
        error.contains("unsupported LEF statement 'EEQ' in MACRO 'INVX1'"),
        "{error}"
    );
}

#[test]
fn top_level_ignored_singleton_is_censused() {
    let text = MACRO_WITH_FOREIGN.replace(
        "VERSION 5.8 ;\n",
        "VERSION 5.8 ;\nNOWIREEXTENSIONATPIN ON ;\n",
    );
    let library = parse_lef(&text).unwrap();
    assert_eq!(
        library.skipped,
        ["NOWIREEXTENSIONATPIN", "FOREIGN", "SYMMETRY"]
    );
}

#[test]
fn in_subset_golden_canonical_bytes_are_unchanged() {
    // A file entirely inside the pre-widening subset canonicalizes to
    // exactly these bytes; the widening must not perturb the writer.
    let text = "\
VERSION 5.8 ;
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.1 ;
END metal1
MACRO INVX1
  CLASS CORE ;
  SIZE 1.25 BY 2.5 ;
  ORIGIN 0.0 0.0 ;
  SITE core ;
  OBS
    LAYER metal1 ;
      RECT 0.1 0.1 0.9 0.3 ;
  END
END INVX1
END LIBRARY
";
    let library = parse_lef(text).unwrap();
    assert!(library.skipped.is_empty());
    let expected = "\
VERSION 5.8 ;
BUSBITCHARS \"[]\" ;
DIVIDERCHAR \"/\" ;
UNITS\n  DATABASE MICRONS 1000 ;\nEND UNITS\nLAYER metal1\n  TYPE ROUTING ;\n  WIDTH 0.1 ;\nEND metal1\nMACRO INVX1\n  CLASS CORE ;\n  SIZE 1.25 BY 2.5 ;\n  ORIGIN 0.0 0.0 ;\n  SITE core ;\n  OBS\n    LAYER metal1 ;\n    RECT 0.1 0.1 0.9 0.3 ;\n  END\nEND INVX1\nEND LIBRARY\n";
    assert_eq!(write_lef(&library).unwrap(), expected);
}
