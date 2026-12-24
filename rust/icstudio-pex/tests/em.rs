//! Analytic EM tests over the public `icstudio-pex` surface: 2.5D
//! electrostatic extraction against the parallel-plate formula, planar
//! method of moments, modal reduction, and the shared flattening helper.

use std::collections::BTreeMap;

use icstudio_pex::{
    Conductor, DielectricLayer, EPS0, ElectrostaticExtraction, ElectrostaticOptions, MomProblem,
    Panel, extract_electrostatic, flatten_rectangles, reduce, solve_mom,
};
use icstudio_project::{Geometry, Instance, Layout, LayoutCell, LayoutShape, Rect, Transform};

fn rect(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Rect {
    Rect::new(min_x, min_y, max_x, max_y).unwrap()
}

fn relative(actual: f64, expected: f64) -> f64 {
    (actual - expected).abs() / expected.abs()
}

/// Two full-width plates `separation` apart in a uniform dielectric.
fn parallel_plates(separation: i64, width: i64, spacing: i64) -> ElectrostaticExtraction {
    let bounds = rect(0, 0, 100, 300);
    let layers = [DielectricLayer {
        z_bottom: 0,
        z_top: 300,
        relative_permittivity: 1.0,
    }];
    let conductors = [
        Conductor {
            name: "bottom".to_string(),
            rect: rect(0, 0, 100, width),
            z: 100,
        },
        Conductor {
            name: "top".to_string(),
            rect: rect(0, 0, 100, width),
            z: 100 + separation,
        },
    ];
    let options = ElectrostaticOptions {
        spacing: (spacing, 3),
        unit_in_meters: 1e-6,
        ..ElectrostaticOptions::default()
    };
    extract_electrostatic(bounds, &layers, &conductors, &options).unwrap()
}

#[test]
fn parallel_plates_match_the_analytic_capacitance() {
    let separation = 10;
    let width = 100;
    let extraction = parallel_plates(separation, width, 2);
    let expected = EPS0 * (100.0 * 1e-6) * (width as f64 * 1e-6) / (separation as f64 * 1e-6);
    let mutual = -extraction.capacitance.mutual(0, 1);
    assert!(
        relative(mutual, expected) < 0.05,
        "mutual {mutual} expected {expected}"
    );
    assert_eq!(extraction.capacitance.conductors, vec!["bottom", "top"]);
    assert!(extraction.capacitance.is_symmetric(1e-12));
    assert!(extraction.capacitance.is_positive_definite(1e-12));
    assert!(extraction.capacitance.mutual(0, 0) > 0.0);
    assert!(extraction.capacitance.mutual(1, 1) > 0.0);
    // The plates span the full width, so the uniform-field solution is exact
    // up to the conjugate-gradient tolerance.
    assert!(extraction.residual <= 1e-10, "{}", extraction.residual);
    assert!(extraction.iterations > 0);
    assert!(extraction.mesh_cells > 0);
}

#[test]
fn three_conductors_are_symmetric_with_positive_diagonals() {
    let bounds = rect(0, 0, 120, 400);
    let layers = [DielectricLayer {
        z_bottom: 0,
        z_top: 400,
        relative_permittivity: 3.9,
    }];
    let conductors = [
        Conductor {
            name: "a".to_string(),
            rect: rect(10, 0, 70, 80),
            z: 100,
        },
        Conductor {
            name: "b".to_string(),
            rect: rect(50, 0, 110, 80),
            z: 130,
        },
        Conductor {
            name: "c".to_string(),
            rect: rect(0, 0, 40, 80),
            z: 160,
        },
    ];
    let options = ElectrostaticOptions {
        spacing: (4, 4),
        ..ElectrostaticOptions::default()
    };
    let matrix = extract_electrostatic(bounds, &layers, &conductors, &options)
        .unwrap()
        .capacitance;
    assert_eq!(matrix.dimension(), 3);
    assert!(matrix.is_symmetric(1e-12));
    for i in 0..3 {
        assert!(matrix.mutual(i, i) > 0.0, "diagonal {i}");
        assert!(matrix.to_ground()[i] > 0.0, "ground {i}");
        for j in 0..3 {
            if i != j {
                // Maxwell convention: coupling is negative.
                assert!(matrix.mutual(i, j) < 0.0, "coupling ({i}, {j})");
            }
        }
    }
    assert!(matrix.is_positive_definite(1e-12));
}

#[test]
fn conductors_must_share_the_cross_section_width() {
    let bounds = rect(0, 0, 20, 40);
    let layers = [DielectricLayer {
        z_bottom: 0,
        z_top: 40,
        relative_permittivity: 1.0,
    }];
    let conductors = [
        Conductor {
            name: "a".to_string(),
            rect: rect(0, 0, 10, 10),
            z: 10,
        },
        Conductor {
            name: "b".to_string(),
            rect: rect(0, 0, 10, 20),
            z: 20,
        },
    ];
    let options = ElectrostaticOptions {
        spacing: (2, 2),
        ..ElectrostaticOptions::default()
    };
    let error = extract_electrostatic(bounds, &layers, &conductors, &options).unwrap_err();
    assert!(error.0.contains("cross-section width"), "{error}");
}

#[test]
fn a_single_conductor_has_positive_ground_capacitance() {
    let bounds = rect(0, 0, 50, 100);
    let layers = [DielectricLayer {
        z_bottom: 0,
        z_top: 100,
        relative_permittivity: 2.0,
    }];
    let conductors = [Conductor {
        name: "plate".to_string(),
        rect: rect(10, 0, 40, 20),
        z: 50,
    }];
    let options = ElectrostaticOptions {
        spacing: (2, 2),
        ..ElectrostaticOptions::default()
    };
    let matrix = extract_electrostatic(bounds, &layers, &conductors, &options)
        .unwrap()
        .capacitance;
    assert_eq!(matrix.dimension(), 1);
    assert!(matrix.to_ground()[0] > 0.0);
    assert!(matrix.is_positive_definite(0.0));
}

/// Finite-width plates: the mutual capacitance at one spacing.
fn finite_width_mutual(spacing: i64) -> f64 {
    let bounds = rect(0, 0, 80, 160);
    let layers = [DielectricLayer {
        z_bottom: 0,
        z_top: 160,
        relative_permittivity: 1.0,
    }];
    let conductors = [
        Conductor {
            name: "bottom".to_string(),
            rect: rect(20, 0, 60, 40),
            z: 60,
        },
        Conductor {
            name: "top".to_string(),
            rect: rect(20, 0, 60, 40),
            z: 70,
        },
    ];
    let options = ElectrostaticOptions {
        spacing: (spacing, spacing),
        ..ElectrostaticOptions::default()
    };
    -extract_electrostatic(bounds, &layers, &conductors, &options)
        .unwrap()
        .capacitance
        .mutual(0, 1)
}

#[test]
fn mesh_refinement_does_not_worsen_the_error() {
    // The unit-spacing solution is the reference; a near-uniform field makes
    // the improvement small, so the tolerance allows a plateau as documented.
    let reference = finite_width_mutual(1);
    let coarse = finite_width_mutual(5);
    let fine = finite_width_mutual(2);
    let coarse_error = (coarse - reference).abs();
    let fine_error = (fine - reference).abs();
    assert!(
        fine_error <= coarse_error * 1.0001,
        "fine error {fine_error} vs coarse error {coarse_error} (reference {reference})"
    );
}

/// One square plate tiled into `n x n` panels.
fn plate_panels(conductor: usize, z: i64, origin: i64, side: i64, n: i64) -> Vec<Panel> {
    let step = side / n;
    let mut panels = Vec::with_capacity((n * n) as usize);
    for i in 0..n {
        for j in 0..n {
            panels.push(Panel {
                conductor,
                rect: rect(
                    origin + i * step,
                    origin + j * step,
                    origin + (i + 1) * step,
                    origin + (j + 1) * step,
                ),
                z,
            });
        }
    }
    panels
}

#[test]
fn mom_parallel_plates_are_within_ten_percent() {
    let side = 30;
    let separation = 1;
    let n = 6;
    let mut panels = plate_panels(0, 0, 0, side, n);
    panels.extend(plate_panels(1, separation, 0, side, n));
    let problem = MomProblem {
        conductors: vec!["bottom".to_string(), "top".to_string()],
        panels,
        unit_in_meters: 1e-6,
    };
    let solution = solve_mom(&problem).unwrap();
    let expected = EPS0 * (side as f64 * 1e-6) * (side as f64 * 1e-6) / (separation as f64 * 1e-6);
    let mutual = -solution.capacitance.mutual(0, 1);
    assert!(
        relative(mutual, expected) < 0.10,
        "mutual {mutual} expected {expected}"
    );
    assert!(solution.capacitance.is_symmetric(1e-12));
    assert!(solution.capacitance.mutual(0, 0) > 0.0);
    assert!(solution.capacitance.mutual(1, 1) > 0.0);
}

#[test]
fn reduction_of_an_extracted_matrix_is_passive() {
    let extraction = parallel_plates(10, 100, 4);
    let model = reduce(&extraction.capacitance, 2).unwrap();
    assert!(model.passive);
    assert_eq!(model.order(), 2);
    assert_eq!(model.truncated, 0);
    assert!(model.margin > 0.0);
    assert!(model.minimum_eigenvalue > 0.0);
}

#[test]
fn flattening_follows_instance_transforms() {
    let leaf = LayoutCell {
        labels: Vec::new(),
        name: "LEAF".to_string(),
        shapes: vec![LayoutShape {
            layer: 1,
            datatype: 2,
            geometry: Geometry::Rectangle(rect(0, 0, 10, 2)),
        }],
        instances: Vec::new(),
    };
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes: vec![LayoutShape {
            layer: 3,
            datatype: 0,
            geometry: Geometry::Rectangle(rect(5, 5, 6, 6)),
        }],
        instances: vec![Instance {
            name: "leaf".to_string(),
            cell: "LEAF".to_string(),
            origin: (0, 0),
            transform: Transform::R90,
        }],
    };
    let mut cells = BTreeMap::new();
    cells.insert("TOP".to_string(), top);
    cells.insert("LEAF".to_string(), leaf);
    let layout = Layout {
        name: "flatten_demo".to_string(),
        dbu_in_meters: 1e-6,
        top: "TOP".to_string(),
        cells,
    };
    let rectangles = flatten_rectangles(&layout).unwrap();
    assert_eq!(rectangles.len(), 2);
    assert_eq!(rectangles[0].layer, 3);
    assert_eq!(rectangles[0].rect, rect(5, 5, 6, 6));
    // R90 maps (x, y) to (-y, x): the 10 x 2 leaf becomes 2 wide, 10 tall.
    assert_eq!(rectangles[1].layer, 1);
    assert_eq!(rectangles[1].datatype, 2);
    assert_eq!(rectangles[1].rect, rect(-2, 0, 0, 10));
}
