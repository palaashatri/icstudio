#![allow(clippy::needless_range_loop)]

//! Dense linear algebra for the reference simulator.
//!
//! MNA systems for the reference engine are small; a dense LU factorization
//! with partial pivoting is the auditable baseline. A sparse solver may replace
//! it later only with identical results.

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
}
