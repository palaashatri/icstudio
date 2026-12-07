//! Small dense and iterative linear algebra for the EM solvers.
//!
//! These are auditable reference implementations with explicit bounds:
//! dense LU with partial pivoting for the method-of-moments systems,
//! conjugate gradients with a Jacobi preconditioner for the sparse
//! finite-difference systems, cyclic Jacobi eigenvalues for the symmetric
//! reduction, and a Cholesky probe for positive definiteness. Nothing here
//! allocates beyond the caller's matrix size.

#![allow(clippy::needless_range_loop)]

/// LU factorization with partial pivoting, reusable for several right-hand
/// sides (the method of moments drives one right-hand side per conductor).
#[derive(Debug, Clone)]
pub(crate) struct DenseLu {
    lu: Vec<Vec<f64>>,
    /// `permutation[k]` is the original row now stored at position `k`.
    permutation: Vec<usize>,
}

impl DenseLu {
    /// Factors a square matrix; returns an error when it is not square or a
    /// pivot is zero or non-finite (singular system).
    pub(crate) fn factor(a: &[Vec<f64>]) -> Result<Self, String> {
        let n = a.len();
        if n == 0 || a.iter().any(|row| row.len() != n) {
            return Err("dense solve needs a non-empty square matrix".to_string());
        }
        let mut lu: Vec<Vec<f64>> = a.to_vec();
        let mut permutation: Vec<usize> = (0..n).collect();
        for column in 0..n {
            let mut pivot = column;
            let mut best = lu[column][column].abs();
            for row in column + 1..n {
                let candidate = lu[row][column].abs();
                if candidate > best {
                    best = candidate;
                    pivot = row;
                }
            }
            if best == 0.0 || !best.is_finite() {
                return Err("singular dense matrix".to_string());
            }
            if pivot != column {
                lu.swap(column, pivot);
                permutation.swap(column, pivot);
            }
            let diagonal = lu[column][column];
            for row in column + 1..n {
                let factor = lu[row][column] / diagonal;
                if factor == 0.0 {
                    continue;
                }
                lu[row][column] = factor;
                for k in column + 1..n {
                    lu[row][k] -= factor * lu[column][k];
                }
            }
        }
        Ok(DenseLu { lu, permutation })
    }

    /// Solves `A x = b` with the stored factorization.
    pub(crate) fn solve(&self, b: &[f64]) -> Result<Vec<f64>, String> {
        let n = self.lu.len();
        if b.len() != n {
            return Err("right-hand side does not match the factored matrix".to_string());
        }
        let mut x: Vec<f64> = self.permutation.iter().map(|&row| b[row]).collect();
        for column in 0..n {
            for row in column + 1..n {
                x[row] -= self.lu[row][column] * x[column];
            }
        }
        for row in (0..n).rev() {
            let mut sum = x[row];
            for column in row + 1..n {
                sum -= self.lu[row][column] * x[column];
            }
            let diagonal = self.lu[row][row];
            if diagonal == 0.0 {
                return Err("singular dense matrix".to_string());
            }
            x[row] = sum / diagonal;
        }
        Ok(x)
    }
}

/// Solves the dense system `a x = b` with LU and partial pivoting.
///
/// The input matrix is left untouched. Returns an error when the matrix is not
/// square, the right-hand side does not match, or a pivot is zero or
/// non-finite (singular system).
#[cfg(test)]
pub(crate) fn solve_dense(a: &[Vec<f64>], b: &[f64]) -> Result<Vec<f64>, String> {
    DenseLu::factor(a)?.solve(b)
}

/// Outcome of one preconditioned conjugate-gradient solve.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CgOutcome {
    /// Approximate solution of `A x = b`.
    pub solution: Vec<f64>,
    /// Number of matrix-vector products performed.
    pub iterations: usize,
    /// Relative residual `||b - A x|| / ||b||` (zero when `b` is zero).
    pub residual: f64,
    /// Whether the tolerance was reached before the iteration cap.
    pub converged: bool,
}

/// Solves a symmetric positive-definite system with conjugate gradients and a
/// Jacobi preconditioner.
///
/// `apply` computes one matrix-vector product into the output slice and
/// `diagonal` is the main diagonal of the operator (all entries strictly
/// positive). Iteration stops when the relative residual reaches `tolerance`
/// or after `max_iterations` products; the outcome reports which happened.
pub(crate) fn conjugate_gradient_jacobi(
    apply: impl Fn(&[f64], &mut [f64]),
    diagonal: &[f64],
    b: &[f64],
    tolerance: f64,
    max_iterations: usize,
) -> Result<CgOutcome, String> {
    let n = b.len();
    if diagonal.len() != n {
        return Err("Jacobi preconditioner does not match the right-hand side".to_string());
    }
    if diagonal
        .iter()
        .any(|entry| !entry.is_finite() || *entry <= 0.0)
    {
        return Err("Jacobi preconditioner needs a strictly positive diagonal".to_string());
    }
    let norm_b = norm(b);
    if norm_b == 0.0 {
        return Ok(CgOutcome {
            solution: vec![0.0; n],
            iterations: 0,
            residual: 0.0,
            converged: true,
        });
    }
    let mut x = vec![0.0; n];
    let mut r = b.to_vec();
    let mut z: Vec<f64> = r
        .iter()
        .zip(diagonal)
        .map(|(value, diagonal)| value / diagonal)
        .collect();
    let mut p = z.clone();
    let mut rz: f64 = dot(&r, &z);
    let mut product = vec![0.0; n];
    for iteration in 1..=max_iterations {
        apply(&p, &mut product);
        let curvature = dot(&p, &product);
        if !curvature.is_finite() || curvature <= 0.0 {
            return Err(
                "conjugate gradient operator is not positive definite on the search direction"
                    .to_string(),
            );
        }
        let alpha = rz / curvature;
        for index in 0..n {
            x[index] += alpha * p[index];
            r[index] -= alpha * product[index];
        }
        let residual = norm(&r) / norm_b;
        if residual <= tolerance {
            return Ok(CgOutcome {
                solution: x,
                iterations: iteration,
                residual,
                converged: true,
            });
        }
        for index in 0..n {
            z[index] = r[index] / diagonal[index];
        }
        let rz_next = dot(&r, &z);
        let beta = rz_next / rz;
        for index in 0..n {
            p[index] = z[index] + beta * p[index];
        }
        rz = rz_next;
    }
    let residual = norm(&r) / norm_b;
    Ok(CgOutcome {
        solution: x,
        iterations: max_iterations,
        residual,
        converged: false,
    })
}

/// Eigenvalues and eigenvectors of a symmetric matrix by cyclic Jacobi
/// rotations.
///
/// Returns `(eigenvalues, vectors)` in the matrix's original index order;
/// `vectors[k]` is the unit eigenvector for `eigenvalues[k]`. Rotations stop
/// when the off-diagonal Frobenius norm falls below `tolerance` times the
/// matrix Frobenius norm, or after `max_sweeps` sweeps.
pub(crate) fn jacobi_eigen(
    matrix: &[Vec<f64>],
    tolerance: f64,
    max_sweeps: usize,
) -> Result<(Vec<f64>, Vec<Vec<f64>>), String> {
    let n = matrix.len();
    if n == 0 || matrix.iter().any(|row| row.len() != n) {
        return Err("Jacobi eigenvalues need a non-empty square matrix".to_string());
    }
    for row in 0..n {
        for column in row + 1..n {
            let scale = matrix[row][row].abs() + matrix[column][column].abs() + 1.0;
            if (matrix[row][column] - matrix[column][row]).abs() > 1e-12 * scale {
                return Err("Jacobi eigenvalues need a symmetric matrix".to_string());
            }
        }
    }
    let mut a = matrix.to_vec();
    let mut v = vec![vec![0.0; n]; n];
    for (index, row) in v.iter_mut().enumerate() {
        row[index] = 1.0;
    }
    let scale = frobenius(&a).max(f64::MIN_POSITIVE);
    for _ in 0..max_sweeps {
        let mut off = 0.0;
        for p in 0..n {
            for q in p + 1..n {
                off += a[p][q] * a[p][q];
            }
        }
        if off.sqrt() <= tolerance * scale {
            break;
        }
        for p in 0..n {
            for q in p + 1..n {
                if a[p][q] == 0.0 {
                    continue;
                }
                let theta = (a[q][q] - a[p][p]) / (2.0 * a[p][q]);
                let t = if theta >= 0.0 {
                    1.0 / (theta + (theta * theta + 1.0).sqrt())
                } else {
                    -1.0 / (-theta + (theta * theta + 1.0).sqrt())
                };
                let c = 1.0 / (t * t + 1.0).sqrt();
                let s = t * c;
                for k in 0..n {
                    let akp = a[k][p];
                    let akq = a[k][q];
                    a[k][p] = c * akp - s * akq;
                    a[k][q] = s * akp + c * akq;
                }
                for k in 0..n {
                    let apk = a[p][k];
                    let aqk = a[q][k];
                    a[p][k] = c * apk - s * aqk;
                    a[q][k] = s * apk + c * aqk;
                }
                for row in v.iter_mut() {
                    let vkp = row[p];
                    let vkq = row[q];
                    row[p] = c * vkp - s * vkq;
                    row[q] = s * vkp + c * vkq;
                }
            }
        }
    }
    let eigenvalues: Vec<f64> = (0..n).map(|index| a[index][index]).collect();
    let vectors: Vec<Vec<f64>> = (0..n)
        .map(|k| (0..n).map(|index| v[index][k]).collect())
        .collect();
    Ok((eigenvalues, vectors))
}

/// Cholesky probe: whether a symmetric matrix is positive definite.
///
/// Only the lower triangle is read (the caller checks symmetry). A pivot at or
/// below `tolerance` times the largest absolute diagonal entry rejects.
pub(crate) fn is_positive_definite(matrix: &[Vec<f64>], tolerance: f64) -> bool {
    let n = matrix.len();
    if n == 0 || matrix.iter().any(|row| row.len() != n) {
        return false;
    }
    let scale = matrix
        .iter()
        .enumerate()
        .map(|(index, row)| row[index].abs())
        .fold(0.0, f64::max)
        .max(f64::MIN_POSITIVE);
    let mut l = vec![vec![0.0; n]; n];
    for i in 0..n {
        for j in 0..=i {
            let mut sum = matrix[i][j];
            for k in 0..j {
                sum -= l[i][k] * l[j][k];
            }
            if i == j {
                if !sum.is_finite() || sum <= tolerance * scale {
                    return false;
                }
                l[i][j] = sum.sqrt();
            } else {
                l[i][j] = sum / l[j][j];
            }
        }
    }
    true
}

fn dot(left: &[f64], right: &[f64]) -> f64 {
    left.iter().zip(right).map(|(a, b)| a * b).sum()
}

fn norm(values: &[f64]) -> f64 {
    dot(values, values).sqrt()
}

fn frobenius(matrix: &[Vec<f64>]) -> f64 {
    matrix
        .iter()
        .flat_map(|row| row.iter())
        .map(|value| value * value)
        .sum::<f64>()
        .sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_solve_matches_a_known_system() {
        let a = vec![
            vec![2.0, 1.0, -1.0],
            vec![-3.0, -1.0, 2.0],
            vec![-2.0, 1.0, 2.0],
        ];
        let x = solve_dense(&a, &[8.0, -11.0, -3.0]).unwrap();
        assert!((x[0] - 2.0).abs() < 1e-12);
        assert!((x[1] - 3.0).abs() < 1e-12);
        assert!((x[2] + 1.0).abs() < 1e-12);
        // The input is not consumed.
        assert_eq!(a[0], vec![2.0, 1.0, -1.0]);
    }

    #[test]
    fn singular_dense_systems_are_rejected() {
        let a = vec![vec![1.0, 2.0], vec![2.0, 4.0]];
        assert!(solve_dense(&a, &[1.0, 2.0]).is_err());
    }

    #[test]
    fn conjugate_gradient_solves_a_spd_system() {
        // A = [[4,1],[1,3]], b = [1,2]; solution [1/11, 7/11].
        let a = [[4.0, 1.0], [1.0, 3.0]];
        let apply = |x: &[f64], out: &mut [f64]| {
            out[0] = a[0][0] * x[0] + a[0][1] * x[1];
            out[1] = a[1][0] * x[0] + a[1][1] * x[1];
        };
        let outcome =
            conjugate_gradient_jacobi(apply, &[4.0, 3.0], &[1.0, 2.0], 1e-14, 16).unwrap();
        assert!(outcome.converged);
        assert!((outcome.solution[0] - 1.0 / 11.0).abs() < 1e-12);
        assert!((outcome.solution[1] - 7.0 / 11.0).abs() < 1e-12);
        assert!(outcome.residual <= 1e-14);
    }

    #[test]
    fn conjugate_gradient_reports_the_iteration_cap() {
        // A two-dimensional system needs more than one product to reach a
        // tight tolerance, so the cap is reported as non-convergence.
        let a = [[4.0, 1.0], [1.0, 3.0]];
        let apply = |x: &[f64], out: &mut [f64]| {
            out[0] = a[0][0] * x[0] + a[0][1] * x[1];
            out[1] = a[1][0] * x[0] + a[1][1] * x[1];
        };
        let outcome = conjugate_gradient_jacobi(apply, &[4.0, 3.0], &[1.0, 2.0], 1e-30, 1).unwrap();
        assert_eq!(outcome.iterations, 1);
        assert!(!outcome.converged);
        assert!(outcome.residual > 0.0);
    }

    #[test]
    fn jacobi_eigenvalues_match_the_analytic_spectrum() {
        // [[2,1],[1,2]] has eigenvalues 3 and 1.
        let matrix = vec![vec![2.0, 1.0], vec![1.0, 2.0]];
        let (mut eigenvalues, vectors) = jacobi_eigen(&matrix, 1e-14, 100).unwrap();
        eigenvalues.sort_by(|a, b| b.partial_cmp(a).unwrap());
        assert!((eigenvalues[0] - 3.0).abs() < 1e-12);
        assert!((eigenvalues[1] - 1.0).abs() < 1e-12);
        // Eigenvectors are orthonormal.
        let first = &vectors[0];
        let second = &vectors[1];
        assert!((dot(first, first) - 1.0).abs() < 1e-12);
        assert!(dot(first, second).abs() < 1e-12);
    }

    #[test]
    fn jacobi_eigenvalues_reject_asymmetric_input() {
        let matrix = vec![vec![1.0, 2.0], vec![0.0, 1.0]];
        assert!(jacobi_eigen(&matrix, 1e-12, 10).is_err());
    }

    #[test]
    fn definiteness_probe_accepts_spd_and_rejects_indefinite() {
        assert!(is_positive_definite(&[vec![2.0, 1.0], vec![1.0, 2.0]], 0.0));
        assert!(!is_positive_definite(
            &[vec![1.0, 2.0], vec![2.0, 1.0]],
            0.0
        ));
        assert!(!is_positive_definite(&[vec![0.0]], 0.0));
    }
}
