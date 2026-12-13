//! Synthetic PIN/PORT/POLYGON macro-model tests: pin direction/use/shape,
//! raw `ANTENNA*` retention, port grouping with `RECT` and `POLYGON` shapes,
//! `POLYGON` in `OBS` coexisting with rects, canonical write/reparse equality
//! (including pins), and named refusals for malformed or unmodelled forms.
//! All inputs are small inline synthetic strings; no external PDK file is
//! vendored or read.

use icstudio_project::Geometry;
use icstudio_project::lefdef::{LefShape, parse_def, parse_lef, write_lef};

const PIN_LEF: &str = "\
VERSION 5.8 ;
LAYER metal1
  TYPE ROUTING ;
  WIDTH 0.1 ;
END metal1
LAYER via1
  TYPE CUT ;
END via1
MACRO INVX1
  CLASS CORE ;
  SIZE 1.25 BY 2.5 ;
  ORIGIN 0.0 0.0 ;
  SITE core ;
  PIN A
    DIRECTION INPUT ;
    USE SIGNAL ;
    SHAPE ABUTMENT ;
    ANTENNAGATEAREA 0.126 ;
    ANTENNADIFFAREA 0.5 ;
    ANTENNAPARTIALMETALAREA 1.25 metal1 ;
    PORT
      LAYER metal1 ;
        RECT 0.1 0.1 0.4 0.3 ;
        POLYGON 0.5 0.1 0.9 0.1 0.9 0.3 ;
    END
    PORT
      LAYER via1 ;
        RECT 0.2 0.2 0.3 0.3 ;
    END
  END A
  PIN Y
    PORT
      LAYER metal1 ;
        RECT 1.0 1.0 1.1 1.2 ;
    END
  END Y
  PIN Z
    DIRECTION OUTPUT ;
  END Z
  OBS
    LAYER metal1 ;
      RECT 0.1 0.1 0.9 0.3 ;
      POLYGON 0.1 0.4 0.9 0.4 0.9 0.6 ;
  END
END INVX1
END LIBRARY
";

#[test]
fn pin_direction_use_shape_antenna_and_ports_are_retained() {
    let library = parse_lef(PIN_LEF).expect("synthetic PIN LEF parses");
    assert!(library.skipped.is_empty(), "{:?}", library.skipped);
    let mac = &library.macros[0];
    assert_eq!(mac.pins.len(), 3);

    let a = &mac.pins[0];
    assert_eq!(a.name, "A");
    assert_eq!(a.direction.as_deref(), Some("INPUT"));
    assert_eq!(a.use_.as_deref(), Some("SIGNAL"));
    assert_eq!(a.shape.as_deref(), Some("ABUTMENT"));
    let antenna: Vec<(&str, f64, Option<&str>)> = a
        .antenna
        .iter()
        .map(|entry| (entry.kind.as_str(), entry.area, entry.layer.as_deref()))
        .collect();
    assert_eq!(
        antenna,
        [
            ("ANTENNAGATEAREA", 0.126, None),
            ("ANTENNADIFFAREA", 0.5, None),
            ("ANTENNAPARTIALMETALAREA", 1.25, Some("metal1")),
        ]
    );
    assert_eq!(a.ports.len(), 2);
    assert_eq!(a.ports[0].shapes.len(), 2);
    assert_eq!(a.ports[0].shapes[0].layer, "metal1");
    assert_eq!(
        a.ports[0].shapes[0].shape,
        LefShape::Rect((0.1, 0.1, 0.4, 0.3))
    );
    assert_eq!(
        a.ports[0].shapes[1].shape,
        LefShape::Polygon(vec![(0.5, 0.1), (0.9, 0.1), (0.9, 0.3)])
    );
    assert_eq!(a.ports[1].shapes[0].layer, "via1");
    assert_eq!(
        a.ports[1].shapes[0].shape,
        LefShape::Rect((0.2, 0.2, 0.3, 0.3))
    );

    // A bare PIN (PORT only, as fd_pr emits) and a pin without any PORT.
    let y = &mac.pins[1];
    assert_eq!(y.direction, None);
    assert_eq!(y.use_, None);
    assert_eq!(y.shape, None);
    assert!(y.antenna.is_empty());
    assert_eq!(y.ports.len(), 1);
    let z = &mac.pins[2];
    assert_eq!(z.direction.as_deref(), Some("OUTPUT"));
    assert!(z.ports.is_empty());
}

#[test]
fn polygon_in_obs_coexists_with_rects() {
    let library = parse_lef(PIN_LEF).unwrap();
    let mac = &library.macros[0];
    assert_eq!(mac.obs.len(), 1);
    assert_eq!(mac.obs[0].layer, "metal1");
    assert_eq!(mac.obs[0].rect, (0.1, 0.1, 0.9, 0.3));
    assert_eq!(mac.obs_polygons.len(), 1);
    assert_eq!(mac.obs_polygons[0].layer, "metal1");
    assert_eq!(
        mac.obs_polygons[0].points,
        [(0.1, 0.4), (0.9, 0.4), (0.9, 0.6)]
    );
}

#[test]
fn pin_and_polygon_write_reparse_equal_including_pins() {
    let library = parse_lef(PIN_LEF).unwrap();
    let text = write_lef(&library).unwrap();
    assert!(text.contains("PIN A"), "{text}");
    assert!(text.contains("DIRECTION INPUT ;"), "{text}");
    assert!(text.contains("USE SIGNAL ;"), "{text}");
    assert!(text.contains("SHAPE ABUTMENT ;"), "{text}");
    assert!(text.contains("ANTENNAGATEAREA 0.126 ;"), "{text}");
    assert!(
        text.contains("ANTENNAPARTIALMETALAREA 1.25 metal1 ;"),
        "{text}"
    );
    assert!(text.contains("POLYGON 0.5 0.1 0.9 0.1 0.9 0.3 ;"), "{text}");
    assert!(text.contains("POLYGON 0.1 0.4 0.9 0.4 0.9 0.6 ;"), "{text}");
    let reparsed = parse_lef(&text).unwrap();
    assert!(reparsed.skipped.is_empty(), "{text}");
    assert_eq!(reparsed, library);
    // Second emission is a fixed point of the canonical writer.
    assert_eq!(write_lef(&reparsed).unwrap(), text);
}

#[test]
fn obs_polygon_converts_to_layout_polygon_but_pin_shapes_do_not() {
    let lef = parse_lef(PIN_LEF).unwrap();
    let def = parse_def(
        "DESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nCOMPONENTS 0 ;\nEND COMPONENTS\n\
         NETS 0 ;\nEND NETS\nEND DESIGN\n",
    )
    .unwrap();
    let layout = def.to_layout(&lef).unwrap();
    let cell = &layout.cells["INVX1"];
    // OBS rect + OBS polygon only: pin port shapes are LEF-model content,
    // not layout shapes (the layout model has no pin tag).
    assert_eq!(cell.shapes.len(), 2, "{:?}", cell.shapes);
    assert!(matches!(cell.shapes[0].geometry, Geometry::Rectangle(_)));
    assert_eq!(
        cell.shapes[1].geometry,
        Geometry::Polygon(vec![(100, 400), (900, 400), (900, 600)])
    );
}

#[test]
fn malformed_antenna_form_is_a_named_refusal() {
    // A second bare number (area/layer pairs list) is not the retained
    // '<area> [layer]' form; it must not be silently swallowed.
    let text = PIN_LEF.replace(
        "ANTENNAPARTIALMETALAREA 1.25 metal1 ;",
        "ANTENNAPARTIALMETALAREA 1.0 2.0 ;",
    );
    let error = parse_lef(&text).unwrap_err().to_string();
    assert!(
        error.contains("unsupported ANTENNAPARTIALMETALAREA statement in PIN 'A'"),
        "{error}"
    );
}

#[test]
fn polygon_too_few_points_or_odd_coordinates_are_named_refusals() {
    let too_few = PIN_LEF.replace(
        "POLYGON 0.1 0.4 0.9 0.4 0.9 0.6 ;",
        "POLYGON 0.1 0.4 0.9 0.4 ;",
    );
    let error = parse_lef(&too_few).unwrap_err().to_string();
    assert!(
        error.contains("POLYGON in OBS of MACRO 'INVX1' must contain at least 3 points, found 2"),
        "{error}"
    );

    let odd = PIN_LEF.replace("POLYGON 0.1 0.4 0.9 0.4 0.9 0.6 ;", "POLYGON 0.1 0.4 0.9 ;");
    let error = parse_lef(&odd).unwrap_err().to_string();
    assert!(
        error.contains("POLYGON in OBS of MACRO 'INVX1' has an odd coordinate count"),
        "{error}"
    );
}

#[test]
fn rect_in_port_before_layer_is_a_named_refusal() {
    let text = PIN_LEF.replacen(
        "      LAYER metal1 ;\n        RECT 0.1 0.1 0.4 0.3 ;",
        "      RECT 0.1 0.1 0.4 0.3 ;",
        1,
    );
    let error = parse_lef(&text).unwrap_err().to_string();
    assert!(
        error.contains("RECT in PORT of PIN 'A' in MACRO 'INVX1' appears before any LAYER"),
        "{error}"
    );
}

#[test]
fn duplicate_pin_and_unmodelled_pin_statement_are_named_refusals() {
    let duplicate = PIN_LEF.replace(
        "  PIN Y\n",
        "  PIN A\n    DIRECTION OUTPUT ;\n  END A\n  PIN Y\n",
    );
    let error = parse_lef(&duplicate).unwrap_err().to_string();
    assert!(
        error.contains("duplicate PIN 'A' in MACRO 'INVX1'"),
        "{error}"
    );

    let mustjoin = PIN_LEF.replace("    DIRECTION INPUT ;", "    MUSTJOIN B ;");
    let error = parse_lef(&mustjoin).unwrap_err().to_string();
    assert!(
        error.contains("unsupported LEF statement 'MUSTJOIN' in PIN 'A' in MACRO 'INVX1'"),
        "{error}"
    );
}

#[test]
fn undeclared_port_layer_is_named_with_port_context() {
    let text = PIN_LEF.replacen("LAYER metal1 ;", "LAYER ghost1 ;", 1);
    let error = parse_lef(&text).unwrap_err().to_string();
    assert!(
        error.contains("unknown layer 'ghost1' in PORT of PIN 'A' in MACRO 'INVX1'"),
        "{error}"
    );
}

#[test]
fn writer_rejects_truncated_polygon_and_duplicate_pin() {
    let mut library = parse_lef(PIN_LEF).unwrap();
    library.macros[0].obs_polygons[0].points.truncate(2);
    let error = write_lef(&library).unwrap_err().to_string();
    assert!(
        error.contains("POLYGON in OBS of LEF MACRO 'INVX1'") && error.contains("at least 3"),
        "{error}"
    );

    let mut library = parse_lef(PIN_LEF).unwrap();
    let duplicate = library.macros[0].pins[0].clone();
    library.macros[0].pins.push(duplicate);
    let error = write_lef(&library).unwrap_err().to_string();
    assert!(
        error.contains("duplicate PIN 'A' in LEF MACRO 'INVX1'"),
        "{error}"
    );
}
