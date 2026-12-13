//! Passivity-aware modal reduction of a capacitance matrix.
//!
//! The symmetric Maxwell matrix is diagonalised with cyclic Jacobi rotations,
//! its negative eigenvalues are projected onto the positive semi-definite
//! cone (absolute value), negligible eigenvalues are dropped, and the largest
//! [`reduce`] order eigenvalues are retained. The result reports whether the
//! input was passive (no negative eigenvalue beyond rounding), the original
//! minimum eigenvalue, the smallest retained eigenvalue (the passivity
//! margin), and how many modes were truncated. Ordering is deterministic:
//! descending eigenvalue, ties broken by the original index.

use crate::PexError;
use crate::electrostatic::CapacitanceMatrix;
use crate::linalg::jacobi_eigen;

/// Convergence tolerance of the Jacobi eigenvalue iteration.
const JACOBI_TOLERANCE: f64 = 1e-12;
/// Sweep cap of the Jacobi eigenvalue iteration.
const JACOBI_MAX_SWEEPS: usize = 100;
/// Eigenvalues at or below this fraction of the largest magnitude are
/// treated as negligible rounding noise and dropped.
const NEGLIGIBLE_FRACTION: f64 = 1e-12;

/// One reduced modal model of a capacitance matrix.
#[derive(Debug, Clone, PartialEq)]
pub struct ReducedModel {
    /// Retained eigenvalues after projection, largest first.
    pub eigenvalues: Vec<f64>,
    /// Matching unit eigenvectors (`vectors[k]` belongs to `eigenvalues[k]`).
    pub vectors: Vec<Vec<f64>>,
    /// Whether the input had no negative eigenvalue beyond rounding.
    pub passive: bool,
    /// Number of modes dropped (negligible values or the order cap).
    pub truncated: usize,
    /// Smallest retained eigenvalue after projection (the passivity margin);
    /// zero when nothing was retained.
    pub margin: f64,
    /// Smallest eigenvalue of the original matrix (negative when indefinite).
    pub minimum_eigenvalue: f64,
}

impl ReducedModel {
    /// Number of retained modes.
    pub fn order(&self) -> usize {
        self.eigenvalues.len()
    }

    /// Rebuilds the reduced matrix `sum_k lambda_k v_k v_k^T` in the original
    /// basis (for a full-rank reduction of a passive matrix this is the input).
    pub fn reconstruct(&self) -> Vec<Vec<f64>> {
        let dimension = self.vectors.first().map(Vec::len).unwrap_or(0);
        let mut matrix = vec![vec![0.0; dimension]; dimension];
        for (eigenvalue, vector) in self.eigenvalues.iter().zip(&self.vectors) {
            for row in 0..dimension {
                for column in 0..dimension {
                    matrix[row][column] += eigenvalue * vector[row] * vector[column];
                }
            }
        }
        matrix
    }
}

/// Reduces `matrix` to at most `max_order` passive modes.
///
/// Returns an error for an empty matrix, a zero order, or a matrix that is not
/// square/finite (the latter already rejected by [`CapacitanceMatrix::new`]).
pub fn reduce(matrix: &CapacitanceMatrix, max_order: usize) -> Result<ReducedModel, PexError> {
    if max_order == 0 {
        return Err(PexError("reduction order must be positive".to_string()));
    }
    let dimension = matrix.dimension();
    let (eigenvalues, vectors) =
        jacobi_eigen(&matrix.values, JACOBI_TOLERANCE, JACOBI_MAX_SWEEPS).map_err(PexError)?;
    let minimum_eigenvalue = eigenvalues.iter().copied().fold(f64::INFINITY, f64::min);
    let scale = eigenvalues
        .iter()
        .map(|value| value.abs())
        .fold(0.0, f64::max)
        .max(f64::MIN_POSITIVE);
    let threshold = NEGLIGIBLE_FRACTION * scale;
    // Project onto the SPD cone, drop round-off modes, then order by size.
    let mut candidates: Vec<(f64, usize)> = eigenvalues
        .iter()
        .enumerate()
        .map(|(index, value)| (value.abs(), index))
        .filter(|(value, _)| *value > threshold)
        .collect();
    candidates.sort_by(|left, right| {
        right
            .0
            .partial_cmp(&left.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(left.1.cmp(&right.1))
    });
    let kept = candidates.len().min(max_order);
    let retained = &candidates[..kept];
    let projected_eigenvalues: Vec<f64> = retained.iter().map(|(value, _)| *value).collect();
    let projected_vectors: Vec<Vec<f64>> = retained
        .iter()
        .map(|(_, index)| vectors[*index].clone())
        .collect();
    let margin = projected_eigenvalues
        .iter()
        .copied()
        .fold(f64::INFINITY, f64::min);
    Ok(ReducedModel {
        eigenvalues: projected_eigenvalues,
        vectors: projected_vectors,
        passive: minimum_eigenvalue >= -threshold,
        truncated: dimension - kept,
        margin: if kept == 0 { 0.0 } else { margin },
        minimum_eigenvalue,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matrix(values: Vec<Vec<f64>>) -> CapacitanceMatrix {
        let names = (0..values.len()).map(|index| format!("c{index}")).collect();
        CapacitanceMatrix::new(names, values).unwrap()
    }

    fn maximum_difference(left: &[Vec<f64>], right: &[Vec<f64>]) -> f64 {
        left.iter()
            .flatten()
            .zip(right.iter().flatten())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max)
    }

    #[test]
    fn a_full_rank_reduction_is_exact() {
        let values = vec![
            vec![4.0, 1.0, 0.5],
            vec![1.0, 3.0, -0.25],
            vec![0.5, -0.25, 2.0],
        ];
        let model = reduce(&matrix(values.clone()), 8).unwrap();
        assert!(model.passive);
        assert_eq!(model.truncated, 0);
        assert_eq!(model.order(), 3);
        assert!(maximum_difference(&model.reconstruct(), &values) < 1e-9);
        // Eigenvalues are ordered largest first and the margin is the last.
        assert!(model.eigenvalues.windows(2).all(|pair| pair[0] >= pair[1]));
        assert_eq!(model.margin, model.eigenvalues[2]);
    }

    #[test]
    fn truncation_preserves_the_dominant_eigenvalues() {
        let values = vec![
            vec![10.0, 0.0, 0.0, 0.0],
            vec![0.0, 5.0, 0.0, 0.0],
            vec![0.0, 0.0, 1.0, 0.0],
            vec![0.0, 0.0, 0.0, 0.01],
        ];
        let model = reduce(&matrix(values), 2).unwrap();
        assert_eq!(model.order(), 2);
        assert_eq!(model.truncated, 2);
        assert!((model.eigenvalues[0] - 10.0).abs() < 1e-6);
        assert!((model.eigenvalues[1] - 5.0).abs() < 1e-6);
        assert_eq!(model.margin, 5.0);
    }

    #[test]
    fn indefinite_inputs_are_projected_and_reported() {
        let values = vec![
            vec![-2.0, 0.0, 0.0],
            vec![0.0, 3.0, 0.0],
            vec![0.0, 0.0, 1.0],
        ];
        let model = reduce(&matrix(values), 8).unwrap();
        assert!(!model.passive);
        assert!((model.minimum_eigenvalue + 2.0).abs() < 1e-12);
        // The negative mode is mirrored into the cone and ordered by size.
        assert!((model.eigenvalues[0] - 3.0).abs() < 1e-12);
        assert!((model.eigenvalues[1] - 2.0).abs() < 1e-12);
        assert!((model.eigenvalues[2] - 1.0).abs() < 1e-12);
        assert_eq!(model.margin, 1.0);
        assert_eq!(model.truncated, 0);
    }

    #[test]
    fn negligible_modes_are_dropped() {
        let values = vec![vec![1.0, 0.0], vec![0.0, 1e-16]];
        let model = reduce(&matrix(values), 8).unwrap();
        assert_eq!(model.order(), 1);
        assert_eq!(model.truncated, 1);
        assert_eq!(model.eigenvalues, vec![1.0]);
    }

    #[test]
    fn ordering_is_deterministic_for_repeated_eigenvalues() {
        let values = vec![
            vec![2.0, 0.0, 0.0],
            vec![0.0, 2.0, 0.0],
            vec![0.0, 0.0, 2.0],
        ];
        let first = reduce(&matrix(values.clone()), 8).unwrap();
        let second = reduce(&matrix(values), 8).unwrap();
        assert_eq!(first, second);
        assert_eq!(first.eigenvalues, vec![2.0, 2.0, 2.0]);
        // Ties keep the original index order.
        assert_eq!(
            first.vectors,
            vec![
                vec![1.0, 0.0, 0.0],
                vec![0.0, 1.0, 0.0],
                vec![0.0, 0.0, 1.0]
            ]
        );
    }

    #[test]
    fn a_zero_order_is_rejected() {
        assert!(reduce(&matrix(vec![vec![1.0]]), 0).is_err());
    }
}
