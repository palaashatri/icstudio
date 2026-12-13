//! Planar method-of-moments capacitance prototype.
//!
//! Conductors are rectangles in the x-y plane at exact z heights. Each
//! rectangle is a panel carrying a piecewise-constant surface charge, and the
//! Galerkin potential-coefficient matrix is the area average of the free-space
//! Green's function `G = 1 / (4 pi eps0 |r - r'|)`:
//!
//! `P[i][j] = (1 / (A_i A_j)) * integral_i integral_j G dA dA'`.
//!
//! The self term is analytic. For a rectangle of sides `a` and `b` the double
//! area integral of `1/r` is
//!
//! `J(a, b) = (2/3) * (3 a b^2 asinh(a/b) + 3 a^2 b asinh(b/a) + a^3 + b^3 - (a^2+b^2)^{3/2})`
//!
//! so `P[i][i] = J(a, b) / (4 pi eps0 A^2)`; the formula follows from
//! integrating the corner potential of a uniformly charged rectangle and is
//! checked against numerical quadrature in the tests. Mutual terms use a 4x4
//! tensor Gauss-Legendre rule on each panel.
//!
//! Unit conductor potentials give one right-hand side per conductor, solved
//! with dense LU (factored once). The conductor charge is the sum of its panel
//! charges, so `C[i][j]` is the charge on conductor `j` when `i` is driven;
//! the matrix is symmetrised afterwards like the electrostatic one.

use icstudio_project::Rect;

use crate::PexError;
use crate::electrostatic::{CapacitanceMatrix, EPS0};
use crate::linalg::DenseLu;

/// Four-point Gauss-Legendre nodes on `[-1, 1]`.
const GAUSS_NODES: [f64; 4] = [
    -0.861_136_311_594_052_6,
    -0.339_981_043_584_856_3,
    0.339_981_043_584_856_3,
    0.861_136_311_594_052_6,
];
/// Four-point Gauss-Legendre weights on `[-1, 1]`.
const GAUSS_WEIGHTS: [f64; 4] = [
    0.347_854_845_137_453_8,
    0.652_145_154_862_546_1,
    0.652_145_154_862_546_1,
    0.347_854_845_137_453_8,
];

/// One rectangular charge panel.
#[derive(Debug, Clone, PartialEq)]
pub struct Panel {
    /// Index into [`MomProblem::conductors`].
    pub conductor: usize,
    /// Panel footprint in the x-y plane (mesh units).
    pub rect: Rect,
    /// Panel height (mesh units).
    pub z: i64,
}

/// A planar method-of-moments problem.
#[derive(Debug, Clone, PartialEq)]
pub struct MomProblem {
    /// Unique conductor names.
    pub conductors: Vec<String>,
    /// Charge panels; every panel belongs to one conductor.
    pub panels: Vec<Panel>,
    /// Physical size of one mesh unit, in metres.
    pub unit_in_meters: f64,
}

/// Result of one planar MoM solve.
#[derive(Debug, Clone, PartialEq)]
pub struct MomSolution {
    /// Symmetrised Maxwell capacitance matrix in farads.
    pub capacitance: CapacitanceMatrix,
    /// Number of charge panels.
    pub panels: usize,
}

/// Panel geometry in metres: `(x0, x1, y0, y1, z)`.
type PanelGeometry = (f64, f64, f64, f64, f64);

/// Solves the planar MoM problem for unit conductor potentials.
pub fn solve_mom(problem: &MomProblem) -> Result<MomSolution, PexError> {
    if problem.conductors.is_empty() {
        return Err(PexError(
            "method of moments needs at least one conductor".to_string(),
        ));
    }
    if problem.panels.is_empty() {
        return Err(PexError(
            "method of moments needs at least one panel".to_string(),
        ));
    }
    if !problem.unit_in_meters.is_finite() || problem.unit_in_meters <= 0.0 {
        return Err(PexError(format!(
            "unit_in_meters must be finite and positive, found {}",
            problem.unit_in_meters
        )));
    }
    let mut names = std::collections::BTreeSet::new();
    for name in &problem.conductors {
        if !names.insert(name.clone()) {
            return Err(PexError(format!("duplicate conductor name '{name}'")));
        }
    }
    for panel in &problem.panels {
        panel.rect.validate()?;
        if panel.conductor >= problem.conductors.len() {
            return Err(PexError(format!(
                "panel references conductor {} of {}",
                panel.conductor,
                problem.conductors.len()
            )));
        }
        if panel.rect.min_x >= panel.rect.max_x || panel.rect.min_y >= panel.rect.max_y {
            return Err(PexError("panel must have a positive area".to_string()));
        }
    }
    // Panels on the same plane may not overlap: the mutual kernel would be
    // singular and the charge basis ambiguous.
    for i in 0..problem.panels.len() {
        for j in i + 1..problem.panels.len() {
            let (left, right) = (&problem.panels[i], &problem.panels[j]);
            if left.z != right.z {
                continue;
            }
            let overlap = left.rect.min_x < right.rect.max_x
                && right.rect.min_x < left.rect.max_x
                && left.rect.min_y < right.rect.max_y
                && right.rect.min_y < left.rect.max_y;
            if overlap {
                return Err(PexError(format!(
                    "panels {i} and {j} overlap on the same plane"
                )));
            }
        }
    }

    let matrix = coefficient_matrix(problem)?;
    let factorization = DenseLu::factor(&matrix).map_err(PexError)?;
    let dimension = problem.conductors.len();
    let mut values = vec![vec![0.0; dimension]; dimension];
    for (driven, row) in values.iter_mut().enumerate() {
        let rhs: Vec<f64> = problem
            .panels
            .iter()
            .map(|panel| if panel.conductor == driven { 1.0 } else { 0.0 })
            .collect();
        let charge = factorization.solve(&rhs).map_err(PexError)?;
        let mut totals = vec![0.0; dimension];
        for (panel, value) in problem.panels.iter().zip(&charge) {
            totals[panel.conductor] += value;
        }
        for (target, total) in totals.into_iter().enumerate() {
            row[target] = total;
        }
    }
    for i in 0..dimension {
        for j in i + 1..dimension {
            let mean = 0.5 * (values[i][j] + values[j][i]);
            values[i][j] = mean;
            values[j][i] = mean;
        }
    }
    let capacitance = CapacitanceMatrix::new(problem.conductors.clone(), values)?;
    Ok(MomSolution {
        capacitance,
        panels: problem.panels.len(),
    })
}

/// Potential-coefficient matrix in inverse farads.
fn coefficient_matrix(problem: &MomProblem) -> Result<Vec<Vec<f64>>, PexError> {
    let unit = problem.unit_in_meters;
    let geometries: Vec<PanelGeometry> = problem
        .panels
        .iter()
        .map(|panel| {
            (
                panel.rect.min_x as f64 * unit,
                panel.rect.max_x as f64 * unit,
                panel.rect.min_y as f64 * unit,
                panel.rect.max_y as f64 * unit,
                panel.z as f64 * unit,
            )
        })
        .collect();
    let count = geometries.len();
    let mut matrix = vec![vec![0.0; count]; count];
    for i in 0..count {
        for j in i..count {
            let value = if i == j {
                self_coefficient(geometries[i])
            } else {
                mutual_coefficient(geometries[i], geometries[j])
            };
            matrix[i][j] = value;
            matrix[j][i] = value;
        }
    }
    Ok(matrix)
}

/// Analytic self term: the average Green's function over one rectangle.
fn self_coefficient(panel: PanelGeometry) -> f64 {
    let a = panel.1 - panel.0;
    let b = panel.3 - panel.2;
    let area = a * b;
    rectangle_inverse_distance_integral(a, b) / (4.0 * std::f64::consts::PI * EPS0 * area * area)
}

/// Mutual term: 4x4 Gauss quadrature on both panels.
fn mutual_coefficient(left: PanelGeometry, right: PanelGeometry) -> f64 {
    let mut sum = 0.0;
    for (x, y, weight) in quadrature(left) {
        for (x2, y2, weight2) in quadrature(right) {
            let distance =
                ((x - x2).powi(2) + (y - y2).powi(2) + (left.4 - right.4).powi(2)).sqrt();
            sum += weight * weight2 / distance;
        }
    }
    sum / (4.0 * std::f64::consts::PI * EPS0)
}

/// Normalised tensor Gauss points `(x, y, weight)` of one panel.
fn quadrature(panel: PanelGeometry) -> Vec<(f64, f64, f64)> {
    let (x0, x1, y0, y1, _) = panel;
    let center_x = 0.5 * (x0 + x1);
    let center_y = 0.5 * (y0 + y1);
    let half_x = 0.5 * (x1 - x0);
    let half_y = 0.5 * (y1 - y0);
    let mut points = Vec::with_capacity(16);
    for (node_x, weight_x) in GAUSS_NODES.iter().zip(GAUSS_WEIGHTS) {
        for (node_y, weight_y) in GAUSS_NODES.iter().zip(GAUSS_WEIGHTS) {
            points.push((
                center_x + half_x * node_x,
                center_y + half_y * node_y,
                weight_x * weight_y / 4.0,
            ));
        }
    }
    points
}

/// Closed form of `integral over a x b of integral of 1/|r - r'|`:
///
/// `J(a, b) = (2/3) [3 a b^2 asinh(a/b) + 3 a^2 b asinh(b/a) + a^3 + b^3 - (a^2+b^2)^{3/2}]`
///
/// derived by integrating the corner potential of a uniformly charged
/// rectangle over the difference domain. Homogeneous of degree three and
/// symmetric in its arguments.
pub(crate) fn rectangle_inverse_distance_integral(a: f64, b: f64) -> f64 {
    let diagonal = (a * a + b * b).sqrt();
    (2.0 / 3.0)
        * (3.0 * a * b * b * (a / b).asinh()
            + 3.0 * a * a * b * (b / a).asinh()
            + a.powi(3)
            + b.powi(3)
            - diagonal.powi(3))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panel(conductor: usize, z: i64, rect: Rect) -> Panel {
        Panel { conductor, rect, z }
    }

    fn problem(panels: Vec<Panel>) -> MomProblem {
        let conductors = (0..panels
            .iter()
            .map(|panel| panel.conductor)
            .max()
            .map(|index| index + 1)
            .unwrap_or(0))
            .map(|index| format!("c{index}"))
            .collect();
        MomProblem {
            conductors,
            panels,
            unit_in_meters: 1e-6,
        }
    }

    #[test]
    fn self_integral_matches_numerical_quadrature() {
        // Midpoint quadrature of 4 * int_0^a int_0^b (a-u)(b-v)/sqrt(u^2+v^2).
        fn numeric(a: f64, b: f64, steps: usize) -> f64 {
            let du = a / steps as f64;
            let dv = b / steps as f64;
            let mut total = 0.0;
            for i in 0..steps {
                let u = (i as f64 + 0.5) * du;
                for j in 0..steps {
                    let v = (j as f64 + 0.5) * dv;
                    total += (a - u) * (b - v) / (u * u + v * v).sqrt();
                }
            }
            4.0 * total * du * dv
        }
        for (a, b) in [(1.0, 1.0), (2.0, 1.0), (0.5, 3.0), (4.0, 0.25)] {
            let closed = rectangle_inverse_distance_integral(a, b);
            let numeric = numeric(a, b, 400);
            let relative = (closed - numeric).abs() / numeric.abs();
            assert!(relative < 1e-2, "a = {a}, b = {b}: {closed} vs {numeric}");
            // Symmetry and homogeneity of degree three.
            assert!((closed - rectangle_inverse_distance_integral(b, a)).abs() < 1e-12);
            let scaled = rectangle_inverse_distance_integral(2.0 * a, 2.0 * b);
            assert!((scaled - 8.0 * closed).abs() < 1e-9);
        }
    }

    #[test]
    fn coefficient_matrix_is_symmetric_and_positive_definite() {
        let problem = problem(vec![
            panel(0, 0, Rect::new(0, 0, 2, 2).unwrap()),
            panel(1, 0, Rect::new(3, 0, 5, 2).unwrap()),
            panel(1, 2, Rect::new(3, 0, 5, 2).unwrap()),
        ]);
        let matrix = coefficient_matrix(&problem).unwrap();
        for (i, row) in matrix.iter().enumerate() {
            for (j, value) in row.iter().enumerate() {
                assert_eq!(*value, matrix[j][i], "entry ({i}, {j})");
            }
        }
        assert!(crate::linalg::is_positive_definite(&matrix, 0.0));
    }

    #[test]
    fn a_single_panel_has_positive_self_capacitance() {
        let solution =
            solve_mom(&problem(vec![panel(0, 0, Rect::new(0, 0, 4, 4).unwrap())])).unwrap();
        assert_eq!(solution.panels, 1);
        assert!(solution.capacitance.mutual(0, 0) > 0.0);
        assert!(solution.capacitance.to_ground()[0] > 0.0);
    }

    #[test]
    fn overlapping_coplanar_panels_are_rejected() {
        let error = solve_mom(&problem(vec![
            panel(0, 0, Rect::new(0, 0, 4, 4).unwrap()),
            panel(1, 0, Rect::new(2, 2, 6, 6).unwrap()),
        ]))
        .unwrap_err();
        assert!(error.0.contains("overlap"), "{error}");
    }

    #[test]
    fn invalid_panels_are_rejected() {
        assert!(solve_mom(&problem(vec![panel(0, 0, Rect::new(0, 0, 0, 4).unwrap())])).is_err());
        let mut bad = problem(vec![panel(0, 0, Rect::new(0, 0, 4, 4).unwrap())]);
        bad.panels[0].conductor = 3;
        assert!(solve_mom(&bad).is_err());
        let mut bad = problem(vec![panel(0, 0, Rect::new(0, 0, 4, 4).unwrap())]);
        bad.unit_in_meters = 0.0;
        assert!(solve_mom(&bad).is_err());
    }
}
