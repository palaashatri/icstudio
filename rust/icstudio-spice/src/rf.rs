//! Two-port S-parameter extraction at the DC operating point (M5 RF track).
//!
//! # Port model
//!
//! A port is a pair of circuit nodes `(node, reference)`: the port voltage is
//! `V = V(node) - V(reference)` and the port current `I` is the current that
//! enters `node` and returns through `reference`. With `reference = ground`
//! (node 0) this is the usual single-ended port; passing two non-ground
//! terminals describes a differential port. Both terminals participate in KCL,
//! so the reference is a real return path, not an implicit ground.
//!
//! For every frequency the circuit is linearised at the operating point into
//! the same complex MNA matrix as the AC analysis, and one extra branch unknown
//! per port models a Thevenin source: an ideal source `Vs` in series with the
//! reference impedance `z0`, connected between the port terminals. The branch
//! equation is `V - z0 * I_branch = Vs`, where `I_branch` is the MNA current
//! flowing from `node` into the source, so the current delivered into the port
//! is `I = -I_branch`.
//!
//! # Wave definitions
//!
//! Power waves at a real reference impedance `z0`:
//!
//! `a = (V + z0 I) / (2 sqrt(z0))`, `b = (V - z0 I) / (2 sqrt(z0))`.
//!
//! The driven port is excited with `Vs = 2` V, so `a1 = 1/sqrt(z0)` (unit
//! incident wave) and `V1 + z0 I1 = 2` exactly. The other port is terminated in
//! `z0` (its source has `Vs = 0`), so `a2 = 0` and `b2 = V2/sqrt(z0)`. The
//! scattering parameters follow from two solves per frequency:
//!
//! - forward (port 1 driven, port 2 terminated):
//!   `S11 = (V1 - z0 I1) / (V1 + z0 I1)`, `S21 = 2 V2 / (V1 + z0 I1)`;
//! - reverse (port 2 driven, port 1 terminated):
//!   `S22 = (V2 - z0 I2) / (V2 + z0 I2)`, `S12 = 2 V1 / (V2 + z0 I2)`.
//!
//! `V1 + z0 I1` is the incident-wave denominator `2 sqrt(z0) a1 = Vs`, so the
//! transmission formulas reduce to `S21 = 2 V2 / Vs` and `S12 = 2 V1 / Vs`:
//! with the 2 V Thevenin drive they are exactly the opposite-port voltage.
//! Both ports share one real reference impedance, so no port-to-port
//! `sqrt(z0_1 z0_2)` ratio remains.

use crate::{
    Circuit, Complex, SimError, ac_frequencies, invalid,
    linalg::{Matrix, solve_complex},
};

/// Two-port S-parameters over a frequency sweep.
///
/// Every vector has one entry per frequency, in the same order as
/// [`Sparams::frequencies`].
#[derive(Debug, Clone, PartialEq)]
pub struct Sparams {
    /// Sweep frequencies in Hz, log-spaced with both endpoints exact.
    pub frequencies: Vec<f64>,
    /// Input reflection coefficient `S11`.
    pub s11: Vec<Complex>,
    /// Forward transmission `S21`.
    pub s21: Vec<Complex>,
    /// Reverse transmission `S12`.
    pub s12: Vec<Complex>,
    /// Output reflection coefficient `S22`.
    pub s22: Vec<Complex>,
}

impl Sparams {
    /// Number of frequency points.
    pub fn points(&self) -> usize {
        self.frequencies.len()
    }

    /// Worst-case reciprocity error `max |S21 - S12|` over the sweep.
    ///
    /// Zero for a reciprocal network; a large value flags a non-reciprocal or
    /// numerically broken extraction.
    pub fn reciprocity_error(&self) -> f64 {
        self.s21
            .iter()
            .zip(self.s12.iter())
            .map(|(forward, reverse)| (*forward - *reverse).magnitude())
            .fold(0.0, f64::max)
    }

    /// Worst-case unitarity error `max |(S^H S - I)_ij|` over the sweep.
    ///
    /// Zero for a lossless 2-port; a lossy passive network has a positive
    /// value and an active network can exceed one.
    pub fn unitarity_error(&self) -> f64 {
        let mut worst: f64 = 0.0;
        for index in 0..self.frequencies.len() {
            let (s11, s12) = (self.s11[index], self.s12[index]);
            let (s21, s22) = (self.s21[index], self.s22[index]);
            // Columns of S^H S: [|S11|^2+|S21|^2, conj(S11)S12+conj(S21)S22;
            //                       S11 conj(S12)+S21 conj(S22), |S12|^2+|S22|^2].
            let column1 = (s11.abs_squared() + s21.abs_squared() - 1.0).abs();
            let column2 = (s12.abs_squared() + s22.abs_squared() - 1.0).abs();
            let cross = (s11.conj() * s12 + s21.conj() * s22).magnitude();
            worst = worst.max(column1).max(column2).max(cross);
        }
        worst
    }
}

impl Circuit {
    /// Two-port S-parameters from `start_hz` to `stop_hz` over `points`
    /// log-spaced frequencies, at the DC operating point.
    ///
    /// `port1` and `port2` are `(node, reference)` node-index pairs (see the
    /// module documentation); `z0` is the real reference impedance in ohms.
    /// The operating point is solved with the default [`crate::AccuracyMode`].
    pub fn sparameters(
        &self,
        port1: (usize, usize),
        port2: (usize, usize),
        z0: f64,
        start_hz: f64,
        stop_hz: f64,
        points: usize,
    ) -> Result<Sparams, SimError> {
        if !z0.is_finite() || z0 <= 0.0 {
            return Err(invalid(
                "S-parameter reference impedance z0 must be finite and positive",
            ));
        }
        let nodes = self.node_names().len();
        for (label, (node, reference)) in [("port1", port1), ("port2", port2)] {
            if node >= nodes || reference >= nodes {
                return Err(invalid(format!(
                    "{label} references a node outside the circuit"
                )));
            }
            if node == reference {
                return Err(invalid(format!(
                    "{label} terminals must be two distinct nodes"
                )));
            }
        }
        if port1 == port2 {
            return Err(invalid("port1 and port2 must be different ports"));
        }
        let frequencies = ac_frequencies(start_hz, stop_hz, points)?;
        let operating_point = self.operating_point()?;
        let mut s11 = Vec::with_capacity(frequencies.len());
        let mut s21 = Vec::with_capacity(frequencies.len());
        let mut s12 = Vec::with_capacity(frequencies.len());
        let mut s22 = Vec::with_capacity(frequencies.len());
        for frequency in &frequencies {
            let (forward11, forward21) =
                self.scatter(&operating_point, *frequency, port1, port2, z0, true)?;
            let (reverse22, reverse12) =
                self.scatter(&operating_point, *frequency, port1, port2, z0, false)?;
            s11.push(forward11);
            s21.push(forward21);
            s12.push(reverse12);
            s22.push(reverse22);
        }
        Ok(Sparams {
            frequencies,
            s11,
            s21,
            s12,
            s22,
        })
    }

    /// One direction of the S-parameter solve at `frequency`: drives port 1
    /// and returns `(S11, S21)` when `forward`, or drives port 2 and returns
    /// `(S22, S12)`.
    fn scatter(
        &self,
        operating_point: &crate::Solution,
        frequency: f64,
        port1: (usize, usize),
        port2: (usize, usize),
        z0: f64,
        forward: bool,
    ) -> Result<(Complex, Complex), SimError> {
        let (matrix, base) = self.port_matrix(frequency, operating_point, port1, port2, z0)?;
        let mut rhs = vec![Complex::ZERO; base + 2];
        let (driven_row, other_row) = if forward {
            (base, base + 1)
        } else {
            (base + 1, base)
        };
        // 2 V Thevenin source: unit incident power wave.
        rhs[driven_row] = Complex::real(2.0);
        rhs[other_row] = Complex::ZERO;
        let x = solve_complex(&matrix, &rhs)?;
        let driven = if forward { port1 } else { port2 };
        let other = if forward { port2 } else { port1 };
        let driven_voltage = port_voltage(&x, driven.0, driven.1);
        // MNA branch current flows into the source; the port current flows
        // into the network, hence the negation.
        let driven_current = -(x[driven_row]);
        let other_voltage = port_voltage(&x, other.0, other.1);
        let impedance = Complex::real(z0);
        let denominator = driven_voltage + driven_current * impedance;
        let reflection = (driven_voltage - driven_current * impedance) / denominator;
        let transmission = (other_voltage * Complex::real(2.0)) / denominator;
        Ok((reflection, transmission))
    }

    /// The MNA matrix extended with one Thevenin branch per port.
    ///
    /// Returns the matrix and the number of original unknowns; the branch
    /// unknown of port `p` is row `base + p`.
    fn port_matrix(
        &self,
        frequency: f64,
        operating_point: &crate::Solution,
        port1: (usize, usize),
        port2: (usize, usize),
        z0: f64,
    ) -> Result<(Matrix<Complex>, usize), SimError> {
        let base = self.complex_matrix(frequency, operating_point)?;
        let unknowns = self.unknowns();
        let mut matrix: Matrix<Complex> = Matrix::zeros(unknowns + 2);
        for row in 0..unknowns {
            for column in 0..unknowns {
                matrix.set(row, column, base.get(row, column));
            }
        }
        let one = Complex::real(1.0);
        let minus_one = Complex::real(-1.0);
        for (index, (node, reference)) in [port1, port2].into_iter().enumerate() {
            let branch = unknowns + index;
            if node > 0 {
                matrix.add(node - 1, branch, one);
                matrix.add(branch, node - 1, one);
            }
            if reference > 0 {
                matrix.add(reference - 1, branch, minus_one);
                matrix.add(branch, reference - 1, minus_one);
            }
            matrix.add(branch, branch, Complex::real(-z0));
        }
        Ok((matrix, unknowns))
    }
}

/// Node voltage of a complex MNA solution (ground is zero).
fn node_voltage(solution: &[Complex], node: usize) -> Complex {
    if node == 0 {
        Complex::ZERO
    } else {
        solution.get(node - 1).copied().unwrap_or(Complex::ZERO)
    }
}

/// Port voltage `V(node) - V(reference)`.
fn port_voltage(solution: &[Complex], node: usize, reference: usize) -> Complex {
    node_voltage(solution, node) - node_voltage(solution, reference)
}
