//! Analytic 3D field-solver tests over the public `icstudio-pex` surface:
//! parallel plates in a uniform dielectric, a plate over a grounded plane,
//! series layered dielectrics, symmetry, positive diagonals, refinement
//! monotonicity, and passivity-aware reduction.

use icstudio_pex::{
    Conductor, DielectricLayer, EPS0, FieldExtraction, FieldOptions, extract_field, reduce,
};
use icstudio_project::Rect;

/// Side of the square plate footprint, in mesh units.
const SIDE: i64 = 40;

fn rect(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Rect {
    Rect::new(min_x, min_y, max_x, max_y).unwrap()
}

fn relative(actual: f64, expected: f64) -> f64 {
    (actual - expected).abs() / expected.abs()
}

fn layer(z_bottom: i64, z_top: i64, epsilon: f64) -> DielectricLayer {
    DielectricLayer {
        z_bottom,
        z_top,
        relative_permittivity: epsilon,
    }
}

fn plate(name: &str, rect: Rect, z: i64) -> Conductor {
    Conductor {
        name: name.to_string(),
        rect,
        z,
    }
}

fn solve(layers: &[DielectricLayer], conductors: &[Conductor], spacing: i64) -> FieldExtraction {
    extract_field(
        rect(0, 0, SIDE, SIDE),
        layers,
        conductors,
        &FieldOptions {
            spacing: (spacing, spacing, spacing),
            ..FieldOptions::default()
        },
    )
    .unwrap()
}

/// Two full-span plates `separation` apart in a uniform dielectric.
fn parallel_plates(separation: i64, epsilon: f64) -> FieldExtraction {
    let bounds = rect(0, 0, SIDE, SIDE);
    solve(
        &[layer(0, 200, epsilon)],
        &[
            plate("bottom", bounds, 40),
            plate("top", bounds, 40 + separation),
        ],
        4,
    )
}

#[test]
fn parallel_plates_match_the_uniform_field_formula() {
    let separation = 10;
    let epsilon = 2.5;
    let extraction = parallel_plates(separation, epsilon);
    let expected = EPS0 * epsilon * (SIDE as f64 * 1e-6).powi(2) / (separation as f64 * 1e-6);
    let mutual = -extraction.capacitance.mutual(0, 1);
    assert!(
        relative(mutual, expected) < 0.05,
        "mutual {mutual} expected {expected}"
    );
    assert_eq!(extraction.capacitance.conductors, vec!["bottom", "top"]);
    assert!(extraction.capacitance.is_symmetric(0.0));
    assert!(extraction.capacitance.is_positive_definite(0.0));
    assert!(extraction.capacitance.mutual(0, 0) > 0.0);
    assert!(extraction.capacitance.mutual(1, 1) > 0.0);
    assert!(extraction.residual <= 1e-10, "{}", extraction.residual);
    assert!(extraction.iterations > 0);
    assert!(extraction.mesh_nodes > 0);
    assert!(extraction.mesh_cells > 0);
}

#[test]
fn a_plate_above_a_grounded_plane_matches_the_same_formula() {
    let distance = 10;
    let top = 500;
    let epsilon = 3.0;
    let bounds = rect(0, 0, SIDE, SIDE);
    let extraction = solve(
        &[layer(0, top, epsilon)],
        &[plate("plate", bounds, distance)],
        4,
    );
    let expected = EPS0 * epsilon * (SIDE as f64 * 1e-6).powi(2) / (distance as f64 * 1e-6);
    let self_capacitance = extraction.capacitance.mutual(0, 0);
    assert!(
        relative(self_capacitance, expected) < 0.05,
        "self {self_capacitance} expected {expected}"
    );
    assert!(extraction.capacitance.to_ground()[0] > 0.0);
}

#[test]
fn a_two_layer_dielectric_is_the_series_formula() {
    let first = 10;
    let second = 30;
    let top = 500;
    let layers = [
        layer(0, first, 2.0),
        layer(first, first + second, 6.0),
        layer(first + second, top, 1.0),
    ];
    let bounds = rect(0, 0, SIDE, SIDE);
    let extraction = solve(&layers, &[plate("plate", bounds, first + second)], 4);
    let expected =
        EPS0 * (SIDE as f64 * 1e-6).powi(2) / ((first as f64 / 2.0 + second as f64 / 6.0) * 1e-6);
    let self_capacitance = extraction.capacitance.mutual(0, 0);
    assert!(
        relative(self_capacitance, expected) < 0.05,
        "self {self_capacitance} expected {expected}"
    );
}

#[test]
fn the_capacitance_matrix_is_symmetric_with_positive_diagonals() {
    let extraction = solve(
        &[layer(0, 200, 3.9)],
        &[
            plate("a", rect(2, 2, 18, 10), 40),
            plate("b", rect(20, 5, 38, 14), 40),
            plate("c", rect(5, 20, 30, 35), 90),
        ],
        4,
    );
    let matrix = &extraction.capacitance;
    assert_eq!(matrix.dimension(), 3);
    // The pair integral mirrors i <= j, so reciprocity is exact.
    assert_eq!(matrix.mutual(0, 1), matrix.mutual(1, 0));
    assert_eq!(matrix.mutual(0, 2), matrix.mutual(2, 0));
    assert_eq!(matrix.mutual(1, 2), matrix.mutual(2, 1));
    assert!(matrix.is_symmetric(0.0));
    for i in 0..3 {
        assert!(matrix.mutual(i, i) > 0.0, "diagonal {i}");
        assert!(matrix.to_ground()[i] > 0.0, "ground {i}");
    }
    assert!(matrix.is_positive_definite(0.0));
}

#[test]
fn a_single_conductor_has_a_positive_self_capacitance() {
    let extraction = solve(
        &[layer(0, 100, 1.0)],
        &[plate("plate", rect(10, 10, 30, 30), 50)],
        4,
    );
    assert_eq!(extraction.capacitance.dimension(), 1);
    assert!(extraction.capacitance.mutual(0, 0) > 0.0);
    assert!(extraction.capacitance.to_ground()[0] > 0.0);
    assert!(extraction.capacitance.is_positive_definite(0.0));
}

/// Finite-width plates: the mutual capacitance at one spacing.
fn finite_width_mutual(spacing: i64) -> f64 {
    let bounds = rect(0, 0, 40, 40);
    let footprint = rect(15, 15, 25, 25);
    let extraction = extract_field(
        bounds,
        &[layer(0, 60, 1.0)],
        &[plate("bottom", footprint, 20), plate("top", footprint, 30)],
        &FieldOptions {
            spacing: (spacing, spacing, spacing),
            ..FieldOptions::default()
        },
    )
    .unwrap();
    -extraction.capacitance.mutual(0, 1)
}

#[test]
fn mesh_refinement_does_not_worsen_the_error() {
    // The finest solved mesh is the reference; a near-uniform field makes the
    // improvement small, so the tolerance allows a plateau as documented.
    let reference = finite_width_mutual(2);
    let coarse = finite_width_mutual(8);
    let fine = finite_width_mutual(4);
    let coarse_error = (coarse - reference).abs();
    let fine_error = (fine - reference).abs();
    assert!(
        fine_error <= coarse_error * 1.0001,
        "fine error {fine_error} vs coarse error {coarse_error} (reference {reference})"
    );
}

#[test]
fn reduction_preserves_the_dominant_eigenvalue() {
    let extraction = parallel_plates(10, 2.5);
    let matrix = &extraction.capacitance;
    let (a, b, c) = (
        matrix.mutual(0, 0),
        matrix.mutual(0, 1),
        matrix.mutual(1, 1),
    );
    // Analytic eigenvalues of the symmetric 2x2 matrix.
    let dominant = (a + c) / 2.0 + (((a - c) / 2.0).powi(2) + b * b).sqrt();
    let full = reduce(matrix, 2).unwrap();
    let model = reduce(matrix, 1).unwrap();
    assert!(model.passive);
    assert_eq!(model.order(), 1);
    assert_eq!(model.truncated, 1);
    assert!(
        (model.eigenvalues[0] - dominant).abs() <= 1e-9 * dominant,
        "reduced {} vs analytic {dominant}",
        model.eigenvalues[0]
    );
    assert_eq!(model.eigenvalues[0], full.eigenvalues[0]);
}
