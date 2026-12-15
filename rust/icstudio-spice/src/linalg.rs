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
//! - [`SolverKind::SparseLu`] runs a direct sparse LU ([`solve_sparse_lu`]):
//!   a minimum-degree column ordering on the symmetrized pattern plus a
//!   pivot sequence discovered on the first matrix of each pattern are
//!   computed once per pattern (the symbolic factorisation) and replayed —
//!   pivot-frozen — for every later matrix with that pattern, so solutions
//!   are exact solves like the dense path. A zero or non-finite frozen
//!   pivot falls back to dense LU under the same contract as the iterative
//!   path. The default remains [`SolverKind::Dense`].
//!
//! AC and noise analysis still use the dense complex LU ([`solve_complex`]).

use std::collections::{BTreeMap, BTreeSet};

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
    /// Direct sparse LU with a per-pattern symbolic factorisation (minimum-degree
    /// ordering on the symmetrized pattern, pivot sequence discovered on the
    /// first matrix of the pattern and replayed pivot-frozen afterwards),
    /// dense LU when the frozen factorisation cannot be formed. Selectable
    /// only; the default stays [`SolverKind::Dense`] until a benchmark gates
    /// a default change (see [`solve_sparse_lu`]).
    SparseLu,
}

impl SolverKind {
    /// Stable lowercase name for summaries and options.
    pub fn name(self) -> &'static str {
        match self {
            SolverKind::Dense => "dense",
            SolverKind::Sparse => "sparse",
            SolverKind::SparseLu => "sparse-lu",
        }
    }

    /// Parses a solver name; unknown names are `None`.
    pub fn parse(name: &str) -> Option<SolverKind> {
        match name {
            "dense" => Some(SolverKind::Dense),
            "sparse" => Some(SolverKind::Sparse),
            "sparse-lu" => Some(SolverKind::SparseLu),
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
    /// Direct sparse LU factored and solved the system (see [`solve_sparse_lu`]).
    SparseLu,
    /// The primary path failed and dense LU solved the system instead.
    DenseFallback,
}

/// A sparse solve with the path and iteration count that produced it.
#[derive(Debug, Clone, PartialEq)]
pub struct SparseSolution {
    pub solution: Vec<f64>,
    pub method: SolveMethod,
    /// BiCGStab iterations (zero for the direct sparse-LU path and when the
    /// dense fallback ran).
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

/// Exact structural pattern of a [`SparseMatrix`]: the size plus, per row,
/// the sorted stamped columns (explicit zeros included, exactly as stamped).
///
/// Used as the cache key for a symbolic sparse-LU factorisation: two matrices
/// share a symbolic factorisation iff their signatures compare equal, so a
/// hash collision can never silently reuse a wrong fill pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PatternSignature {
    size: usize,
    row_ptr: Vec<usize>,
    columns: Vec<usize>,
}

impl PatternSignature {
    fn of(matrix: &SparseMatrix) -> PatternSignature {
        let size = matrix.size();
        let mut row_ptr = Vec::with_capacity(size + 1);
        let mut columns = Vec::new();
        row_ptr.push(0);
        for row in 0..size {
            columns.extend(matrix.row_entries(row).map(|(column, _)| column));
            row_ptr.push(columns.len());
        }
        PatternSignature {
            size,
            row_ptr,
            columns,
        }
    }
}

/// Minimum-degree ordering of the symmetrized pattern: repeatedly eliminate
/// the lowest-degree active node (ties broken by the lowest index, so the
/// order is deterministic), connecting its neighbours into a clique.
///
/// `adjacency` is consumed in place. Returns the elimination order: position
/// `j` holds the original unknown eliminated at step `j`.
fn minimum_degree_ordering(adjacency: &mut [BTreeSet<usize>]) -> Vec<usize> {
    let size = adjacency.len();
    let mut active = vec![true; size];
    let mut order = Vec::with_capacity(size);
    for _ in 0..size {
        let mut chosen: Option<usize> = None;
        let mut chosen_degree = usize::MAX;
        for node in 0..size {
            if active[node] && adjacency[node].len() < chosen_degree {
                chosen_degree = adjacency[node].len();
                chosen = Some(node);
            }
        }
        let node = chosen.expect("an active node remains");
        let neighbours: Vec<usize> = adjacency[node].iter().copied().collect();
        for (index, &left) in neighbours.iter().enumerate() {
            adjacency[left].remove(&node);
            for &right in neighbours.iter().skip(index + 1) {
                adjacency[left].insert(right);
                adjacency[right].insert(left);
            }
        }
        active[node] = false;
        order.push(node);
    }
    order
}

/// A symbolic sparse-LU factorisation for one [`PatternSignature`]: the
/// minimum-degree column permutation, the pivot-row sequence discovered on
/// the first matrix with that pattern, and the filled `L`/`U` pattern (in
/// pivot-row order and permuted-column coordinates) that sequence induces.
///
/// The pivot sequence is *frozen*: later matrices with the same pattern are
/// factored by replaying exactly these row interchanges in the same column
/// order, with the new values. If a frozen pivot is zero or non-finite for
/// the new values, the factorisation fails and the caller falls back to
/// dense LU (see [`SparseLuSolver`]).
#[derive(Debug, Clone)]
struct SparseLuSymbolic {
    signature: PatternSignature,
    /// `perm[j]` is the original column at permuted position `j`.
    perm: Vec<usize>,
    inv_perm: Vec<usize>,
    /// `pivot_rows[k]` is the original row that pivots at step `k`.
    pivot_rows: Vec<usize>,
    row_ptr: Vec<usize>,
    columns: Vec<usize>,
    diagonal: Vec<usize>,
    /// Per step, the `(row position, factor slot)` pairs eliminated by that
    /// step's pivot row.
    elim_rows: Vec<Vec<(usize, usize)>>,
}

impl SparseLuSymbolic {
    /// Builds the symbolic factorisation for `matrix` by discovering the
    /// pivot sequence on it: sparse Gaussian elimination in the
    /// minimum-degree column order, with partial pivoting (the largest
    /// magnitude entry in the current column among not-yet-pivoted rows)
    /// deciding the row sequence. Entries created by elimination are
    /// inserted into the working rows unconditionally (even when the
    /// computed value is exactly zero), so the extracted pattern is closed
    /// under replaying this elimination with any other values on the same
    /// pattern.
    fn build(matrix: &SparseMatrix) -> Result<SparseLuSymbolic, String> {
        let size = matrix.size();
        let signature = PatternSignature::of(matrix);
        // Symmetrized pattern for the ordering (the MNA matrix itself is
        // nonsymmetric through its branch rows/columns).
        let mut adjacency: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); size];
        for row in 0..size {
            for (column, _) in matrix.row_entries(row) {
                if column != row {
                    adjacency[row].insert(column);
                    adjacency[column].insert(row);
                }
            }
        }
        let perm = minimum_degree_ordering(&mut adjacency);
        let mut inv_perm = vec![0; size];
        for (position, &column) in perm.iter().enumerate() {
            inv_perm[column] = position;
        }
        // Working rows keyed by permuted column.
        let mut work: Vec<BTreeMap<usize, f64>> = vec![BTreeMap::new(); size];
        for row in 0..size {
            for (column, value) in matrix.row_entries(row) {
                work[row].insert(inv_perm[column], value);
            }
        }
        let mut alive = vec![true; size];
        let mut pivot_rows: Vec<usize> = Vec::with_capacity(size);
        let mut pattern_rows: Vec<Vec<usize>> = Vec::with_capacity(size);
        for step in 0..size {
            let mut pivot_row: Option<usize> = None;
            let mut best = 0.0_f64;
            for row in 0..size {
                if alive[row]
                    && let Some(&value) = work[row].get(&step)
                    && value.abs() > best
                {
                    best = value.abs();
                    pivot_row = Some(row);
                }
            }
            let pivot_row = match pivot_row {
                Some(row) if best > 0.0 && best.is_finite() => row,
                _ => {
                    return Err(format!(
                        "sparse LU symbolic discovery found no nonzero pivot in \
                         column {step} of {size} under the minimum-degree order"
                    ));
                }
            };
            let pivot_value = work[pivot_row][&step];
            pattern_rows.push(work[pivot_row].keys().copied().collect());
            pivot_rows.push(pivot_row);
            alive[pivot_row] = false;
            let pivot_entries: Vec<(usize, f64)> = work[pivot_row]
                .iter()
                .filter(|entry| *entry.0 > step)
                .map(|(&column, &value)| (column, value))
                .collect();
            for row in 0..size {
                if alive[row] && work[row].contains_key(&step) {
                    let factor = work[row][&step] / pivot_value;
                    work[row].insert(step, factor);
                    for &(column, value) in &pivot_entries {
                        *work[row].entry(column).or_insert(0.0) -= factor * value;
                    }
                }
            }
        }
        let mut row_ptr = Vec::with_capacity(size + 1);
        let mut columns = Vec::new();
        let mut diagonal = vec![0; size];
        row_ptr.push(0);
        for (row, pattern) in pattern_rows.iter().enumerate() {
            for &column in pattern {
                if column == row {
                    diagonal[row] = columns.len();
                }
                columns.push(column);
            }
            row_ptr.push(columns.len());
        }
        let mut elim_rows: Vec<Vec<(usize, usize)>> = vec![Vec::new(); size];
        for step in 0..size {
            for row in step + 1..size {
                let start = row_ptr[row];
                let pattern = &pattern_rows[row];
                if let Ok(offset) = pattern.binary_search(&step) {
                    elim_rows[step].push((row, start + offset));
                }
            }
        }
        Ok(SparseLuSymbolic {
            signature,
            perm,
            inv_perm,
            pivot_rows,
            row_ptr,
            columns,
            diagonal,
            elim_rows,
        })
    }

    /// Slot of `(row, column)` in the filled pattern, if present. Rows are in
    /// pivot order and columns in permuted coordinates, both sorted.
    fn slot(&self, row: usize, column: usize) -> Option<usize> {
        let start = self.row_ptr[row];
        let end = self.row_ptr[row + 1];
        self.columns[start..end]
            .binary_search(&column)
            .ok()
            .map(|offset| start + offset)
    }

    /// Numeric refactorisation of `matrix` (which must carry this symbolic
    /// factorisation's pattern) by replaying the frozen pivot sequence.
    /// Returns the combined `L`/`U` values in pattern slots, or an error when
    /// a frozen pivot is zero/non-finite or a factor becomes non-finite.
    fn factor(&self, matrix: &SparseMatrix) -> Result<Vec<f64>, String> {
        let size = self.perm.len();
        let mut values = vec![0.0; self.columns.len()];
        for (step, &row) in self.pivot_rows.iter().enumerate() {
            for (column, value) in matrix.row_entries(row) {
                let slot = self.slot(step, self.inv_perm[column]).ok_or_else(|| {
                    format!("sparse LU pattern is missing stamped entry ({row}, {column})")
                })?;
                values[slot] = value;
            }
        }
        const MAX_PIVOT_GROWTH_FACTOR: f64 = 1.0e4;
        for step in 0..size {
            let diagonal = self.diagonal[step];
            let pivot = values[diagonal];
            if pivot == 0.0 || !pivot.is_finite() {
                return Err(format!(
                    "sparse LU refactorisation pivot {step} is zero or non-finite \
                     under the pivot-frozen ordering"
                ));
            }
            // Slots after the diagonal in the pivot row are its `U` entries
            // (columns are sorted), the only sources an elimination reads.
            let row_end = self.row_ptr[step + 1];
            for &(row, factor_slot) in &self.elim_rows[step] {
                let factor = values[factor_slot] / pivot;
                if !factor.is_finite() || factor.abs() > MAX_PIVOT_GROWTH_FACTOR {
                    return Err(format!(
                        "sparse LU refactorisation factor at step {step} exceeds pivot \
                         stability bound under the pivot-frozen ordering"
                    ));
                }
                values[factor_slot] = factor;
                if factor != 0.0 {
                    for source in diagonal + 1..row_end {
                        let target = self.slot(row, self.columns[source]).ok_or_else(|| {
                            "sparse LU pattern is not closed under the frozen \
                                 elimination"
                                .to_string()
                        })?;
                        values[target] -= factor * values[source];
                    }
                }
            }
        }
        if values.iter().any(|value| !value.is_finite()) {
            return Err(
                "sparse LU refactorisation produced non-finite factors under the \
                 pivot-frozen ordering"
                    .to_string(),
            );
        }
        Ok(values)
    }

    /// Solves with factored values from [`SparseLuSymbolic::factor`]:
    /// `P A1 = L U` with `A1` the column-permuted matrix and `P` the frozen
    /// pivot-row order, then un-permutes the columns.
    fn solve_factored(&self, lu: &[f64], b: &[f64]) -> Vec<f64> {
        let size = self.perm.len();
        let mut x: Vec<f64> = self.pivot_rows.iter().map(|&row| b[row]).collect();
        // Forward substitution with the unit-diagonal L (slots before the
        // diagonal in each row).
        for row in 0..size {
            let mut sum = x[row];
            for slot in self.row_ptr[row]..self.diagonal[row] {
                sum -= lu[slot] * x[self.columns[slot]];
            }
            x[row] = sum;
        }
        // Back substitution with U (slots from the diagonal on).
        for row in (0..size).rev() {
            let mut sum = x[row];
            for slot in self.diagonal[row] + 1..self.row_ptr[row + 1] {
                sum -= lu[slot] * x[self.columns[slot]];
            }
            x[row] = sum / lu[self.diagonal[row]];
        }
        let mut solution = vec![0.0; size];
        for (position, &column) in self.perm.iter().enumerate() {
            solution[column] = x[position];
        }
        solution
    }
}

/// Direct sparse-LU solver with a per-pattern symbolic cache.
///
/// The first matrix of each pattern pays the symbolic build (minimum-degree
/// ordering plus the discovery factorisation that freezes the pivot
/// sequence); every later solve with the same pattern only replays the
/// numeric refactorisation. Counters make the reuse observable:
/// [`SparseLuSolver::symbolic_builds`] counts symbolic builds,
/// [`SparseLuSolver::numeric_factorizations`] counts successful primary
/// factorisations, and [`SparseLuSolver::dense_fallbacks`] counts solves the
/// dense fallback produced.
///
/// Failure contract (mirroring [`solve_sparse_with_options`]): when symbolic
/// discovery finds no usable pivot, or a frozen pivot is zero/non-finite on
/// refactorisation, the system is solved by dense LU with partial pivoting
/// instead ([`SolveMethod::DenseFallback`]); an error is returned only when
/// the dense fallback also fails, naming both failures.
#[derive(Debug, Default)]
pub struct SparseLuSolver {
    symbolic: Option<SparseLuSymbolic>,
    symbolic_builds: usize,
    numeric_factorizations: usize,
    dense_fallbacks: usize,
}

impl SparseLuSolver {
    /// An empty solver with no cached symbolic factorisation.
    pub fn new() -> SparseLuSolver {
        SparseLuSolver::default()
    }

    /// How many symbolic factorisations this solver has built.
    pub fn symbolic_builds(&self) -> usize {
        self.symbolic_builds
    }

    /// How many primary (sparse-LU) numeric factorisations succeeded.
    pub fn numeric_factorizations(&self) -> usize {
        self.numeric_factorizations
    }

    /// How many solves fell back to dense LU.
    pub fn dense_fallbacks(&self) -> usize {
        self.dense_fallbacks
    }

    /// Solves `A x = b`, reusing the cached symbolic factorisation when `a`
    /// carries its pattern and building a new one otherwise.
    pub fn solve(&mut self, a: &SparseMatrix, b: &[f64]) -> Result<SparseSolution, String> {
        if b.len() != a.size() {
            return Err("right-hand side has the wrong size".to_string());
        }
        let signature = PatternSignature::of(a);
        let needs_build = match &self.symbolic {
            Some(symbolic) => symbolic.signature != signature,
            None => true,
        };
        if needs_build {
            match SparseLuSymbolic::build(a) {
                Ok(symbolic) => {
                    self.symbolic = Some(symbolic);
                    self.symbolic_builds += 1;
                }
                Err(discovery_error) => {
                    return self.dense_fallback(a, b, &discovery_error);
                }
            }
        }
        let factored = {
            let symbolic = self
                .symbolic
                .as_ref()
                .expect("symbolic factorisation built above");
            symbolic.factor(a)
        };
        let factored = match factored {
            Ok(lu) => Ok(lu),
            Err(error) if !needs_build && error.contains("stability bound") => {
                // Numerical pivot order frozen on an earlier iterate (e.g. a
                // cutoff iteration 0 with GMIN-only pivots) may become unsafe
                // once nonlinear conductances turn on: re-discover pivots once
                // on the current matrix before falling back to dense LU.
                match SparseLuSymbolic::build(a) {
                    Ok(rebuilt) => {
                        self.symbolic = Some(rebuilt);
                        self.symbolic_builds += 1;
                        self.symbolic.as_ref().expect("rebuilt symbolic").factor(a)
                    }
                    Err(_) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        match factored {
            Ok(lu) => {
                self.numeric_factorizations += 1;
                let symbolic = self
                    .symbolic
                    .as_ref()
                    .expect("symbolic factorisation built above");
                Ok(SparseSolution {
                    solution: symbolic.solve_factored(&lu, b),
                    method: SolveMethod::SparseLu,
                    iterations: 0,
                })
            }
            Err(error) => self.dense_fallback(a, b, &error),
        }
    }

    fn dense_fallback(
        &mut self,
        a: &SparseMatrix,
        b: &[f64],
        primary_error: &str,
    ) -> Result<SparseSolution, String> {
        self.dense_fallbacks += 1;
        let solution = solve_real(&a.to_dense(), b).map_err(|dense_error| {
            format!("sparse LU failed ({primary_error}); dense fallback failed ({dense_error})")
        })?;
        Ok(SparseSolution {
            solution,
            method: SolveMethod::DenseFallback,
            iterations: 0,
        })
    }
}

/// Operation counts of the thread-local sparse-LU cache (see
/// [`solve_sparse_lu`]), on the calling thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SparseLuThreadCounts {
    /// Symbolic factorisations built on this thread since the last reset.
    pub symbolic_builds: usize,
    /// Successful primary numeric factorisations on this thread.
    pub numeric_factorizations: usize,
    /// Solves the dense fallback produced on this thread.
    pub dense_fallbacks: usize,
}

thread_local! {
    /// Single-entry cache behind [`solve_sparse_lu`]: the Newton loop calls
    /// [`solve_with_kind`] with no place to hold solver state, so the last
    /// pattern's symbolic factorisation lives here (one per thread, replaced
    /// whenever a different pattern arrives). Correctness never depends on
    /// the cache: a miss rebuilds, and a hit is keyed by the exact pattern
    /// signature.
    static SPARSE_LU_SOLVER: std::cell::RefCell<SparseLuSolver> =
        std::cell::RefCell::new(SparseLuSolver::new());
}

/// Counts of the thread-local sparse-LU cache on the calling thread.
pub fn sparse_lu_counts_on_current_thread() -> SparseLuThreadCounts {
    SPARSE_LU_SOLVER.with(|solver| {
        let solver = solver.borrow();
        SparseLuThreadCounts {
            symbolic_builds: solver.symbolic_builds(),
            numeric_factorizations: solver.numeric_factorizations(),
            dense_fallbacks: solver.dense_fallbacks(),
        }
    })
}

/// Drops the thread-local sparse-LU cache and its counters on the calling
/// thread; the next [`solve_sparse_lu`] rebuilds its symbolic factorisation.
pub fn reset_sparse_lu_on_current_thread() {
    SPARSE_LU_SOLVER.with(|solver| {
        *solver.borrow_mut() = SparseLuSolver::new();
    });
}

/// Solves `A x = b` by direct sparse LU with the default (thread-local)
/// symbolic cache: Newton iterations that stamp the same pattern reuse one
/// symbolic factorisation and only refactor numerically.
///
/// Pivot-frozen semantics: the pivot sequence is discovered on the first
/// matrix seen for a pattern and replayed for later values on that pattern.
/// When discovery finds no nonzero pivot in the minimum-degree column order,
/// or a frozen pivot is zero/non-finite on refactorisation, the system falls
/// back to dense LU with partial pivoting — the same contract as
/// [`solve_sparse_with_options`] — so an error is returned only when both
/// paths fail. Because every successful path is an exact direct solve, the
/// solution is a smooth function of the matrix values (unlike the iterative
/// sparse path, whose tolerance makes it nonsmooth).
pub fn solve_sparse_lu(a: &SparseMatrix, b: &[f64]) -> Result<Vec<f64>, String> {
    SPARSE_LU_SOLVER.with(|solver| {
        solver
            .borrow_mut()
            .solve(a, b)
            .map(|result| result.solution)
    })
}

/// Solves the real MNA system `A x = b` with `kind`.
pub fn solve_with_kind(a: &SparseMatrix, b: &[f64], kind: SolverKind) -> Result<Vec<f64>, String> {
    match kind {
        SolverKind::Dense => solve_real(&a.to_dense(), b),
        SolverKind::Sparse => solve_sparse(a, b),
        SolverKind::SparseLu => solve_sparse_lu(a, b),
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

    #[test]
    fn sparse_lu_kind_is_named_and_parsed_and_default_stays_dense() {
        assert_eq!(SolverKind::SparseLu.name(), "sparse-lu");
        assert_eq!(SolverKind::SparseLu.to_string(), "sparse-lu");
        assert_eq!(SolverKind::parse("sparse-lu"), Some(SolverKind::SparseLu));
        assert_eq!(SolverKind::parse("sparse_lu"), None);
        assert_eq!(SolverKind::default(), SolverKind::Dense);
    }

    #[test]
    fn sparse_lu_ladder_matches_dense_and_reuses_one_symbolic_build() {
        let mut solver = SparseLuSolver::new();
        for iteration in 0..50 {
            let (mut matrix, mut rhs) = ladder_system(32);
            // Same stamped pattern every iteration, changed values.
            let scale = 1.0 + 0.01 * iteration as f64;
            let entries: Vec<(usize, usize, f64)> = (0..matrix.size())
                .flat_map(|row| {
                    matrix
                        .row_entries(row)
                        .map(move |(column, value)| (row, column, value))
                })
                .collect();
            for (row, column, value) in entries {
                matrix.set(row, column, value * scale);
            }
            let branch = matrix.size() - 1;
            rhs[branch] = 1.0 + 0.001 * iteration as f64;
            let result = solver.solve(&matrix, &rhs).unwrap();
            assert_eq!(
                result.method,
                SolveMethod::SparseLu,
                "iteration {iteration}: sparse LU must engage, not fall back"
            );
            if iteration % 10 == 0 || iteration == 49 {
                let dense = solve_real(&matrix.to_dense(), &rhs).unwrap();
                assert_solutions_match(&dense, &result.solution, "sparse-lu ladder");
            }
        }
        assert_eq!(solver.symbolic_builds(), 1);
        assert_eq!(solver.numeric_factorizations(), 50);
        assert_eq!(solver.dense_fallbacks(), 0);
    }

    #[test]
    fn sparse_lu_thread_local_path_reuses_symbolic_across_solves() {
        reset_sparse_lu_on_current_thread();
        let (matrix, rhs) = ladder_system(16);
        let direct = solve_sparse_lu(&matrix, &rhs).unwrap();
        let via_kind = solve_with_kind(&matrix, &rhs, SolverKind::SparseLu).unwrap();
        let dense = solve_real(&matrix.to_dense(), &rhs).unwrap();
        assert_solutions_match(&dense, &direct, "thread-local sparse-lu");
        assert_solutions_match(&dense, &via_kind, "solve_with_kind sparse-lu");
        let counts = sparse_lu_counts_on_current_thread();
        assert_eq!(counts.symbolic_builds, 1, "{counts:?}");
        assert_eq!(counts.numeric_factorizations, 2, "{counts:?}");
        assert_eq!(counts.dense_fallbacks, 0, "{counts:?}");
    }

    #[test]
    fn sparse_lu_zero_frozen_pivot_falls_back_to_dense() {
        // Full 2x2 pattern. On the first matrix the discovery pivot in
        // column 0 is row 1 (3 > 1); on the second matrix that frozen pivot
        // is exactly zero, so refactorisation must fail to dense LU (which
        // pivots on row 0 and solves the nonsingular system exactly).
        let mut first = SparseMatrix::zeros(2);
        first.add(0, 0, 1.0);
        first.add(0, 1, 2.0);
        first.add(1, 0, 3.0);
        first.add(1, 1, 4.0);
        let mut second = SparseMatrix::zeros(2);
        second.add(0, 0, 1.0);
        second.add(0, 1, 2.0);
        second.add(1, 0, 0.0);
        second.add(1, 1, 4.0);
        let mut solver = SparseLuSolver::new();
        let initial = solver.solve(&first, &[5.0, 6.0]).unwrap();
        assert_eq!(initial.method, SolveMethod::SparseLu);
        let dense = solve_real(&second.to_dense(), &[5.0, 6.0]).unwrap();
        let fallback = solver.solve(&second, &[5.0, 6.0]).unwrap();
        assert_eq!(fallback.method, SolveMethod::DenseFallback);
        assert_eq!(solver.dense_fallbacks(), 1);
        assert_solutions_match(&dense, &fallback.solution, "zero frozen pivot");
    }

    #[test]
    fn sparse_lu_both_paths_fail_with_a_clear_error_on_an_inconsistent_system() {
        // Structurally singular and inconsistent: discovery finds no pivot
        // for the second column and the dense fallback is singular too.
        let mut matrix = SparseMatrix::zeros(2);
        matrix.add(0, 0, 1.0);
        matrix.add(0, 1, 2.0);
        matrix.add(1, 0, 2.0);
        matrix.add(1, 1, 4.0);
        let mut solver = SparseLuSolver::new();
        let error = solver
            .solve(&matrix, &[1.0, 3.0])
            .expect_err("singular system must error");
        assert!(
            error.contains("sparse LU failed"),
            "unexpected message: {error}"
        );
        assert!(
            error.contains("dense fallback failed"),
            "unexpected message: {error}"
        );
        assert!(error.contains("singular"), "unexpected message: {error}");
    }
}
