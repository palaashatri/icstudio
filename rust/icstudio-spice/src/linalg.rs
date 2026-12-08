#![allow(clippy::needless_range_loop)]

//! Linear algebra for the reference simulator: MNA assembly plus dense and
//! sparse real solvers.
//!
//! The MNA stamping fills a [`SparseMatrix`] (one sorted column map per row) and
//! the Newton loop picks a solver with [`SolverKind`]:
//!
//! - [`SolverKind::Dense`] (the default) copies the system into a [`Matrix`]
//!   and runs LU with partial pivoting ([`solve_real`]): the auditable
//!   baseline, with unchanged results for existing circuits.
//! - [`SolverKind::Sparse`] runs BiCGStab preconditioned by an ILU(0) of the
//!   matrix's own sparsity pattern ([`solve_sparse`]): no reordering or
//!   fill-reducing permutation, a relative-residual tolerance and an iteration
//!   cap ([`IterativeOptions`]), and a documented dense-LU fallback when the
//!   iteration stalls. An error is returned only when both paths fail.
//!
//! AC and noise analysis still use the dense complex LU ([`solve_complex`]).

use std::collections::BTreeMap;

use crate::complex::Complex;

/// Dense square matrix stored row-major.
#[derive(Debug, Clone, PartialEq)]
pub struct Matrix<T> {
    size: usize,
    data: Vec<T>,
}

impl<T: Copy + Default> Matrix<T> {
    pub fn zeros(size: usize) -> Self {
        Matrix {
            size,
            data: vec![T::default(); size * size],
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn get(&self, row: usize, column: usize) -> T {
        self.data[row * self.size + column]
    }

    pub fn set(&mut self, row: usize, column: usize, value: T) {
        self.data[row * self.size + column] = value;
    }

    pub fn add(&mut self, row: usize, column: usize, value: T)
    where
        T: std::ops::Add<Output = T>,
    {
        let slot = &mut self.data[row * self.size + column];
        *slot = *slot + value;
    }
}

/// Which real linear solver the Newton loop uses for the MNA system.
///
/// The option lives on [`crate::Circuit`] ([`crate::Circuit::with_solver`]);
/// the default is [`SolverKind::Dense`], so existing behaviour is unchanged.
/// AC and noise analysis always use the dense complex LU.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SolverKind {
    /// Dense LU with partial pivoting.
    #[default]
    Dense,
    /// Sparse BiCGStab with an ILU(0) preconditioner, dense LU on non-convergence.
    Sparse,
}

impl SolverKind {
    /// Stable lowercase name for summaries and options.
    pub fn name(self) -> &'static str {
        match self {
            SolverKind::Dense => "dense",
            SolverKind::Sparse => "sparse",
        }
    }

    /// Parses a solver name; unknown names are `None`.
    pub fn parse(name: &str) -> Option<SolverKind> {
        match name {
            "dense" => Some(SolverKind::Dense),
            "sparse" => Some(SolverKind::Sparse),
            _ => None,
        }
    }
}

impl std::fmt::Display for SolverKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// Sparse real square matrix assembled row by row.
///
/// Each row is a sorted map from column to value, so the MNA stamping can add
/// entries in any order (and revisit an entry) without knowing the final
/// pattern; the solver later copies it into CSR. Missing entries read as zero.
/// Explicit zeros are kept, so [`SparseMatrix::nonzeros`] counts the structural
/// entries that were stamped.
#[derive(Debug, Clone, PartialEq)]
pub struct SparseMatrix {
    size: usize,
    rows: Vec<BTreeMap<usize, f64>>,
}

impl SparseMatrix {
    pub fn zeros(size: usize) -> Self {
        SparseMatrix {
            size,
            rows: vec![BTreeMap::new(); size],
        }
    }

    pub fn size(&self) -> usize {
        self.size
    }

    pub fn get(&self, row: usize, column: usize) -> f64 {
        self.rows[row].get(&column).copied().unwrap_or(0.0)
    }

    pub fn add(&mut self, row: usize, column: usize, value: f64) {
        *self.rows[row].entry(column).or_insert(0.0) += value;
    }

    pub fn set(&mut self, row: usize, column: usize, value: f64) {
        self.rows[row].insert(column, value);
    }

    /// Number of stored entries, explicit zeros included.
    pub fn nonzeros(&self) -> usize {
        self.rows.iter().map(BTreeMap::len).sum()
    }

    /// Entries of `row` in ascending column order.
    pub fn row_entries(&self, row: usize) -> impl Iterator<Item = (usize, f64)> + '_ {
        self.rows[row]
            .iter()
            .map(|(&column, &value)| (column, value))
    }

    /// Dense copy for the LU fallback and the residual checks.
    pub fn to_dense(&self) -> Matrix<f64> {
        let mut dense = Matrix::zeros(self.size);
        for (row, entries) in self.rows.iter().enumerate() {
            for (&column, &value) in entries {
                dense.set(row, column, value);
            }
        }
        dense
    }
}

/// Solve `A x = b` for a real dense system using LU with partial pivoting.
pub fn solve_real(a: &Matrix<f64>, b: &[f64]) -> Result<Vec<f64>, String> {
    let n = a.size();
    let mut lu = a.clone();
    let mut x = b.to_vec();
    let mut permutation: Vec<usize> = (0..n).collect();
    for column in 0..n {
        let mut pivot = column;
        let mut best = lu.get(column, column).abs();
        for row in column + 1..n {
            let candidate = lu.get(row, column).abs();
            if candidate > best {
                best = candidate;
                pivot = row;
            }
        }
        if best == 0.0 || !best.is_finite() {
            return Err("singular MNA matrix".to_string());
        }
        if pivot != column {
            for k in 0..n {
                let left = lu.get(column, k);
                let right = lu.get(pivot, k);
                lu.set(column, k, right);
                lu.set(pivot, k, left);
            }
            x.swap(column, pivot);
            permutation.swap(column, pivot);
        }
        let diagonal = lu.get(column, column);
        for row in column + 1..n {
            let factor = lu.get(row, column) / diagonal;
            if factor != 0.0 {
                lu.set(row, column, factor);
                for k in column + 1..n {
                    let value = lu.get(row, k) - factor * lu.get(column, k);
                    lu.set(row, k, value);
                }
                x[row] -= factor * x[column];
            }
        }
    }
    for row in (0..n).rev() {
        let mut sum = x[row];
        for column in row + 1..n {
            sum -= lu.get(row, column) * x[column];
        }
        let diagonal = lu.get(row, row);
        if diagonal == 0.0 {
            return Err("singular MNA matrix".to_string());
        }
        x[row] = sum / diagonal;
    }
    Ok(x)
}

/// Solve `A x = b` for a complex dense system using LU with partial pivoting.
pub fn solve_complex(a: &Matrix<Complex>, b: &[Complex]) -> Result<Vec<Complex>, String> {
    let n = a.size();
    let mut lu = a.clone();
    let mut x = b.to_vec();
    for column in 0..n {
        let mut pivot = column;
        let mut best = lu.get(column, column).magnitude();
        for row in column + 1..n {
            let candidate = lu.get(row, column).magnitude();
            if candidate > best {
                best = candidate;
                pivot = row;
            }
        }
        if best == 0.0 || !best.is_finite() {
            return Err("singular complex MNA matrix".to_string());
        }
        if pivot != column {
            for k in 0..n {
                let left = lu.get(column, k);
                let right = lu.get(pivot, k);
                lu.set(column, k, right);
                lu.set(pivot, k, left);
            }
            x.swap(column, pivot);
        }
        let diagonal = lu.get(column, column);
        for row in column + 1..n {
            let factor = lu.get(row, column) / diagonal;
            if factor != Complex::ZERO {
                lu.set(row, column, factor);
                for k in column + 1..n {
                    let value = lu.get(row, k) - factor * lu.get(column, k);
                    lu.set(row, k, value);
                }
                x[row] = x[row] - factor * x[column];
            }
        }
    }
    for row in (0..n).rev() {
        let mut sum = x[row];
        for column in row + 1..n {
            sum = sum - lu.get(row, column) * x[column];
        }
        let diagonal = lu.get(row, row);
        if diagonal.magnitude() == 0.0 {
            return Err("singular complex MNA matrix".to_string());
        }
        x[row] = sum / diagonal;
    }
    Ok(x)
}

/// Compressed sparse row copy of a [`SparseMatrix`].
///
/// The diagonal is always present (inserted as an explicit zero when the
/// pattern lacks it) so ILU(0) has a pivot slot for every row.
#[derive(Debug, Clone)]
struct Csr {
    size: usize,
    row_ptr: Vec<usize>,
    columns: Vec<usize>,
    values: Vec<f64>,
    /// Position of the `(row, row)` entry in `columns`/`values`.
    diagonal: Vec<usize>,
}

impl Csr {
    fn from_sparse(matrix: &SparseMatrix) -> Csr {
        let size = matrix.size();
        let mut row_ptr = Vec::with_capacity(size + 1);
        let mut columns = Vec::new();
        let mut values = Vec::new();
        let mut diagonal = vec![0; size];
        row_ptr.push(0);
        for row in 0..size {
            let mut entries: Vec<(usize, f64)> = matrix.row_entries(row).collect();
            if !entries.iter().any(|(column, _)| *column == row) {
                entries.push((row, 0.0));
                entries.sort_by_key(|(column, _)| *column);
            }
            for (column, value) in entries {
                if column == row {
                    diagonal[row] = values.len();
                }
                columns.push(column);
                values.push(value);
            }
            row_ptr.push(columns.len());
        }
        Csr {
            size,
            row_ptr,
            columns,
            values,
            diagonal,
        }
    }

    fn multiply(&self, x: &[f64], out: &mut [f64]) {
        for row in 0..self.size {
            let mut sum = 0.0;
            for index in self.row_ptr[row]..self.row_ptr[row + 1] {
                sum += self.values[index] * x[self.columns[index]];
            }
            out[row] = sum;
        }
    }
}

fn dot(left: &[f64], right: &[f64]) -> f64 {
    left.iter().zip(right).map(|(a, b)| a * b).sum()
}

fn norm(values: &[f64]) -> f64 {
    dot(values, values).sqrt()
}

/// ILU(0): `A ~= L U` restricted to `A`'s own sparsity pattern, with a
/// unit-diagonal `L`. The factors overwrite a CSR copy of `A`, so the
/// preconditioner never allocates fill outside the stamped pattern.
#[derive(Debug, Clone)]
struct Ilu0 {
    lu: Csr,
}

impl Ilu0 {
    /// Factors `matrix`.
    ///
    /// A pivot is floored to `1e-12` times the largest diagonal magnitude when
    /// it is structurally zero or smaller than that (an ideal voltage-source
    /// row starts with a zero diagonal). Returns `None` when the factors cannot
    /// be made finite; the caller then degrades to Jacobi.
    fn factor(matrix: &Csr) -> Option<Ilu0> {
        let mut lu = matrix.clone();
        let size = lu.size;
        let mut diagonal_scale = 0.0_f64;
        for row in 0..size {
            diagonal_scale = diagonal_scale.max(lu.values[lu.diagonal[row]].abs());
        }
        let pivot_floor = 1e-12
            * if diagonal_scale > 0.0 {
                diagonal_scale
            } else {
                1.0
            };
        let mut work = vec![0.0; size];
        for row in 0..size {
            let start = lu.row_ptr[row];
            let end = lu.row_ptr[row + 1];
            for index in start..end {
                work[lu.columns[index]] = lu.values[index];
            }
            for index in start..end {
                let column = lu.columns[index];
                if column >= row {
                    break;
                }
                let pivot_index = lu.diagonal[column];
                let mut pivot = lu.values[pivot_index];
                if !pivot.is_finite() || pivot.abs() < pivot_floor {
                    pivot = if pivot < 0.0 {
                        -pivot_floor
                    } else {
                        pivot_floor
                    };
                    lu.values[pivot_index] = pivot;
                }
                let factor = work[column] / pivot;
                work[column] = factor;
                for entry in lu.row_ptr[column]..lu.row_ptr[column + 1] {
                    let target = lu.columns[entry];
                    if target > column {
                        work[target] -= factor * lu.values[entry];
                    }
                }
            }
            for index in start..end {
                let column = lu.columns[index];
                lu.values[index] = work[column];
                work[column] = 0.0;
            }
        }
        if lu.values.iter().any(|value| !value.is_finite()) {
            return None;
        }
        Some(Ilu0 { lu })
    }

    fn apply(&self, r: &[f64], out: &mut [f64]) {
        // Forward substitution with the unit-diagonal L.
        for row in 0..self.lu.size {
            let mut sum = r[row];
            for index in self.lu.row_ptr[row]..self.lu.row_ptr[row + 1] {
                let column = self.lu.columns[index];
                if column < row {
                    sum -= self.lu.values[index] * out[column];
                }
            }
            out[row] = sum;
        }
        // Backward substitution with U.
        for row in (0..self.lu.size).rev() {
            let mut sum = out[row];
            for index in self.lu.row_ptr[row]..self.lu.row_ptr[row + 1] {
                let column = self.lu.columns[index];
                if column > row {
                    sum -= self.lu.values[index] * out[column];
                }
            }
            out[row] = sum / self.lu.values[self.lu.diagonal[row]];
        }
    }
}

/// Diagonal (Jacobi) preconditioner: the inverse of the stored diagonal.
#[derive(Debug, Clone)]
struct Jacobi {
    inverse_diagonal: Vec<f64>,
}

impl Jacobi {
    fn from_csr(matrix: &Csr) -> Jacobi {
        let mut inverse_diagonal = vec![1.0; matrix.size];
        for row in 0..matrix.size {
            let value = matrix.values[matrix.diagonal[row]];
            inverse_diagonal[row] = if value == 0.0 || !value.is_finite() {
                1.0
            } else {
                1.0 / value
            };
        }
        Jacobi { inverse_diagonal }
    }

    fn apply(&self, r: &[f64], out: &mut [f64]) {
        for row in 0..r.len() {
            out[row] = self.inverse_diagonal[row] * r[row];
        }
    }
}

enum Preconditioner {
    Ilu0(Ilu0),
    Jacobi(Jacobi),
}

impl Preconditioner {
    fn for_matrix(matrix: &Csr) -> Preconditioner {
        match Ilu0::factor(matrix) {
            Some(ilu) => Preconditioner::Ilu0(ilu),
            None => Preconditioner::Jacobi(Jacobi::from_csr(matrix)),
        }
    }

    fn apply(&self, r: &[f64], out: &mut [f64]) {
        match self {
            Preconditioner::Ilu0(ilu) => ilu.apply(r, out),
            Preconditioner::Jacobi(jacobi) => jacobi.apply(r, out),
        }
    }
}

/// Tolerance and iteration cap of the sparse BiCGStab path.
///
/// The iteration stops when `||b - A x||_2 <= relative_tolerance * ||b||_2`.
/// Reaching `max_iterations` first is not an error: [`solve_sparse`] then falls
/// back to dense LU. These are reference-engine defaults, not signoff settings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IterativeOptions {
    /// Relative residual the iteration must reach.
    pub relative_tolerance: f64,
    /// Hard cap on BiCGStab iterations before the dense fallback.
    pub max_iterations: usize,
}

impl Default for IterativeOptions {
    fn default() -> Self {
        // Tight enough that the forward error stays below the 1e-9 relative
        // agreement the engine's tests demand on stiff ladders; the residual
        // can still be reduced further before hitting the double-precision
        // roundoff floor of these matrices.
        IterativeOptions {
            relative_tolerance: 1e-13,
            max_iterations: 1000,
        }
    }
}

/// Which path produced a sparse solution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SolveMethod {
    /// BiCGStab reached its tolerance (with an ILU(0) or Jacobi preconditioner).
    Bicgstab,
    /// The iteration stalled and dense LU solved the system instead.
    DenseFallback,
}

/// A sparse solve with the path and iteration count that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct SparseSolution {
    pub solution: Vec<f64>,
    pub method: SolveMethod,
    /// BiCGStab iterations (zero when the dense fallback ran).
    pub iterations: usize,
}

/// BiCGStab on `A x = b` with the ILU(0) (or Jacobi) preconditioner.
fn bicgstab(
    matrix: &Csr,
    b: &[f64],
    options: &IterativeOptions,
) -> Result<(Vec<f64>, usize), String> {
    let size = matrix.size;
    let mut x = vec![0.0; size];
    let mut r = b.to_vec();
    let b_norm = norm(b);
    if b_norm == 0.0 {
        return Ok((x, 0));
    }
    let tolerance = options.relative_tolerance * b_norm;
    if norm(&r) <= tolerance {
        return Ok((x, 0));
    }
    let preconditioner = Preconditioner::for_matrix(matrix);
    let shadow = r.clone();
    let mut p = vec![0.0; size];
    let mut v = vec![0.0; size];
    let mut preconditioned_p = vec![0.0; size];
    let mut s = vec![0.0; size];
    let mut preconditioned_s = vec![0.0; size];
    let mut t = vec![0.0; size];
    let mut rho = 1.0;
    let mut alpha = 1.0;
    let mut omega = 1.0;
    for iteration in 0..options.max_iterations {
        let rho_next = dot(&shadow, &r);
        if !rho_next.is_finite() || rho_next == 0.0 {
            return Err("BiCGStab breakdown: shadow residual is orthogonal".to_string());
        }
        let beta = (rho_next / rho) * (alpha / omega);
        if !beta.is_finite() {
            return Err("BiCGStab breakdown: non-finite direction scale".to_string());
        }
        for index in 0..size {
            p[index] = r[index] + beta * (p[index] - omega * v[index]);
        }
        preconditioner.apply(&p, &mut preconditioned_p);
        matrix.multiply(&preconditioned_p, &mut v);
        let denominator = dot(&shadow, &v);
        if !denominator.is_finite() || denominator == 0.0 {
            return Err("BiCGStab breakdown: alpha denominator".to_string());
        }
        alpha = rho_next / denominator;
        for index in 0..size {
            s[index] = r[index] - alpha * v[index];
        }
        if norm(&s) <= tolerance {
            for index in 0..size {
                x[index] += alpha * preconditioned_p[index];
            }
            return Ok((x, iteration + 1));
        }
        preconditioner.apply(&s, &mut preconditioned_s);
        matrix.multiply(&preconditioned_s, &mut t);
        let t_norm_squared = dot(&t, &t);
        if !t_norm_squared.is_finite() || t_norm_squared == 0.0 {
            return Err("BiCGStab breakdown: omega denominator".to_string());
        }
        omega = dot(&t, &s) / t_norm_squared;
        for index in 0..size {
            x[index] += alpha * preconditioned_p[index] + omega * preconditioned_s[index];
            r[index] = s[index] - omega * t[index];
        }
        if norm(&r) <= tolerance {
            return Ok((x, iteration + 1));
        }
        if !omega.is_finite() || omega == 0.0 {
            return Err("BiCGStab breakdown: omega vanished".to_string());
        }
        rho = rho_next;
    }
    Err(format!(
        "BiCGStab did not reach a relative residual of {:.1e} within {} iterations",
        options.relative_tolerance, options.max_iterations
    ))
}

/// Solves `A x = b` for a sparse real system with the default options.
pub fn solve_sparse(a: &SparseMatrix, b: &[f64]) -> Result<Vec<f64>, String> {
    solve_sparse_with_options(a, b, &IterativeOptions::default()).map(|result| result.solution)
}

/// Solves `A x = b` for a sparse real system, reporting the path taken.
///
/// The primary path is BiCGStab preconditioned by an ILU(0) factorisation of
/// `A`'s own sparsity pattern (never a reordered or filled pattern). A
/// structurally absent diagonal is treated as zero and floored during
/// factorisation; a factorisation that cannot be made finite degrades to a
/// Jacobi preconditioner. If BiCGStab does not reach the tolerance within the
/// iteration cap, the system is solved by dense LU with partial pivoting
/// instead, so an error is returned only when both paths fail.
pub fn solve_sparse_with_options(
    a: &SparseMatrix,
    b: &[f64],
    options: &IterativeOptions,
) -> Result<SparseSolution, String> {
    if b.len() != a.size() {
        return Err("right-hand side has the wrong size".to_string());
    }
    let csr = Csr::from_sparse(a);
    match bicgstab(&csr, b, options) {
        Ok((solution, iterations)) => Ok(SparseSolution {
            solution,
            method: SolveMethod::Bicgstab,
            iterations,
        }),
        Err(iterative_error) => {
            let solution = solve_real(&a.to_dense(), b).map_err(|dense_error| {
                format!(
                    "sparse solver failed ({iterative_error}); dense fallback failed ({dense_error})"
                )
            })?;
            Ok(SparseSolution {
                solution,
                method: SolveMethod::DenseFallback,
                iterations: 0,
            })
        }
    }
}

/// Solves the real MNA system `A x = b` with `kind`.
pub fn solve_with_kind(a: &SparseMatrix, b: &[f64], kind: SolverKind) -> Result<Vec<f64>, String> {
    match kind {
        SolverKind::Dense => solve_real(&a.to_dense(), b),
        SolverKind::Sparse => solve_sparse(a, b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_solve_matches_elimination() {
        let mut a = Matrix::zeros(3);
        a.set(0, 0, 2.0);
        a.set(0, 1, 1.0);
        a.set(0, 2, -1.0);
        a.set(1, 0, -3.0);
        a.set(1, 1, -1.0);
        a.set(1, 2, 2.0);
        a.set(2, 0, -2.0);
        a.set(2, 1, 1.0);
        a.set(2, 2, 2.0);
        let x = solve_real(&a, &[8.0, -11.0, -3.0]).unwrap();
        assert!((x[0] - 2.0).abs() < 1e-12);
        assert!((x[1] - 3.0).abs() < 1e-12);
        assert!((x[2] + 1.0).abs() < 1e-12);
    }

    #[test]
    fn singular_systems_are_rejected() {
        let mut a = Matrix::zeros(2);
        a.set(0, 0, 1.0);
        a.set(0, 1, 2.0);
        a.set(1, 0, 2.0);
        a.set(1, 1, 4.0);
        assert!(solve_real(&a, &[1.0, 2.0]).is_err());
    }

    #[test]
    fn complex_solve_matches_a_known_system() {
        let mut a = Matrix::zeros(2);
        a.set(0, 0, Complex::new(1.0, 1.0));
        a.set(0, 1, Complex::real(1.0));
        a.set(1, 0, Complex::real(1.0));
        a.set(1, 1, Complex::new(1.0, -1.0));
        let b = [Complex::new(3.0, 1.0), Complex::new(1.0, -1.0)];
        let x = solve_complex(&a, &b).unwrap();
        for row in 0..2 {
            let residual = a.get(row, 0) * x[0] + a.get(row, 1) * x[1] - b[row];
            assert!(residual.magnitude() < 1e-12, "residual {residual:?}");
        }
    }

    /// MNA-like RC ladder: `segments` series conductances, a shunt at every
    /// tap, and one ideal-source branch row.
    fn ladder_system(segments: usize) -> (SparseMatrix, Vec<f64>) {
        let unknown_nodes = segments + 1;
        let size = unknown_nodes + 1;
        let branch = unknown_nodes;
        let mut matrix = SparseMatrix::zeros(size);
        let mut rhs = vec![0.0; size];
        matrix.add(0, branch, 1.0);
        matrix.add(branch, 0, 1.0);
        rhs[branch] = 1.0;
        let series = 1e-3;
        let shunt = 1e-3;
        matrix.add(0, 0, shunt);
        for index in 0..segments {
            let a = 1 + index;
            let b = 2 + index;
            matrix.add(a - 1, a - 1, series);
            matrix.add(b - 1, b - 1, series);
            matrix.add(a - 1, b - 1, -series);
            matrix.add(b - 1, a - 1, -series);
            matrix.add(b - 1, b - 1, shunt);
        }
        (matrix, rhs)
    }

    fn assert_solutions_match(expected: &[f64], actual: &[f64], label: &str) {
        assert_eq!(expected.len(), actual.len(), "{label}: length");
        for (index, (expected, actual)) in expected.iter().zip(actual).enumerate() {
            let tolerance = 1e-9 * expected.abs().max(1.0);
            assert!(
                (expected - actual).abs() <= tolerance,
                "{label}: unknown {index}: expected {expected}, got {actual}"
            );
        }
    }

    #[test]
    fn sparse_ladder_matches_dense_lu() {
        let (matrix, rhs) = ladder_system(64);
        let dense = solve_real(&matrix.to_dense(), &rhs).unwrap();
        let sparse =
            solve_sparse_with_options(&matrix, &rhs, &IterativeOptions::default()).unwrap();
        assert_eq!(
            sparse.method,
            SolveMethod::Bicgstab,
            "the ladder must converge iteratively"
        );
        assert!(sparse.iterations < 1000);
        assert_solutions_match(&dense, &sparse.solution, "ladder");
        assert!(matrix.nonzeros() < matrix.size() * matrix.size());
    }

    #[test]
    fn sparse_exhausted_iteration_cap_falls_back_to_dense() {
        let (matrix, rhs) = ladder_system(8);
        let options = IterativeOptions {
            relative_tolerance: 1e-10,
            max_iterations: 0,
        };
        let result = solve_sparse_with_options(&matrix, &rhs, &options).unwrap();
        assert_eq!(result.method, SolveMethod::DenseFallback);
        let dense = solve_real(&matrix.to_dense(), &rhs).unwrap();
        assert_solutions_match(&dense, &result.solution, "fallback");
    }

    #[test]
    fn both_paths_fail_with_a_clear_error_on_an_inconsistent_system() {
        // Structurally singular and inconsistent: neither path can solve it.
        let mut matrix = SparseMatrix::zeros(2);
        matrix.add(0, 0, 1.0);
        matrix.add(0, 1, 2.0);
        matrix.add(1, 0, 2.0);
        matrix.add(1, 1, 4.0);
        let error = solve_sparse(&matrix, &[1.0, 3.0]).expect_err("singular system must error");
        assert!(error.contains("singular"), "unexpected message: {error}");
    }

    #[test]
    fn solver_kinds_are_named_and_parsed() {
        for kind in [SolverKind::Dense, SolverKind::Sparse] {
            assert_eq!(SolverKind::parse(kind.name()), Some(kind));
            assert_eq!(kind.to_string(), kind.name());
        }
        assert_eq!(SolverKind::parse("iterative"), None);
        assert_eq!(SolverKind::default(), SolverKind::Dense);
    }
}
