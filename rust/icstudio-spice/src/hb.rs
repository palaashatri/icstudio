//! Harmonic balance (HB) of a single-tone driven circuit.
//!
//! [`Circuit::harmonic_balance`] finds the periodic steady state truncated
//! to `H` harmonics of a user period by solving the harmonic-domain
//! balance equations with a block Newton iteration. This is the textbook
//! harmonic-balance formulation from public numerical-methods literature
//! (clean-room: no proprietary formulation is used).
//!
//! ## Bounded scope (phase 0+1)
//!
//! Only single-tone (one undamped sine fundamental equal to `1/period`)
//! driven circuits are supported, with hand-rolled DFT/IDFT conversion
//! between `H` harmonics and `M = 3 * (2H + 1)` time samples. Devices in
//! scope: linear R/C/L, independent sources, the Shockley diode, and
//! capacitance-free (bare) Level-1 MOSFET conduction. There are no
//! device charges in this phase, so no displacement terms enter the
//! balance; circuits that would need them are rejected by name (see
//! below) rather than silently approximated.
//!
//! ## Formulation
//!
//! Unknowns are harmonic-major: `[DC, 1cos, 1sin, ..., Hcos, Hsin]`,
//! each block of length `n` (node voltages excluding ground, then
//! voltage-source/inductor branch currents, in [`Circuit::unknowns`]
//! order). A waveform is
//! `x(t) = X0 + sum_k (Xkc cos(k w0 t) + Xks sin(k w0 t))`.
//! The residual is `L_k X_k + DFT_k(I_nl(x(t_m))) - B_k = 0` per harmonic
//! block, where `L_k` is the linear stamp at `k * w0` (R: `G`, C:
//! `j k w0 C`, L: branch with `j k w0 L`, source branch constraints and
//! the `GMIN` shunt on every harmonic), `I_nl` is the per-sample
//! nonlinear device current (diode / bare Level-1 conduction only,
//! evaluated by the existing pure evaluators at the circuit
//! temperature), and `B_k` are the analytic source harmonic
//! coefficients. The Newton Jacobian is `L + DFT * blockdiag(J_m) *
//! IDFT` over the `M` samples; for the diode, `J_m` uses the
//! evaluator's conductance, and zero where the evaluator's
//! exponential cap is active (there the capped current's true
//! derivative is zero, and the Jacobian must be the derivative of
//! the residual actually evaluated). Acceptance is the weighted max residual
//! ratio at most one (row term scales `sum |J_ij x_j| + |rhs_i|` in the
//! engine's Newton pattern), plus a tail guard and an alias
//! self-check (see [`Circuit::harmonic_balance`]).
//!
//! ## Named rejections
//!
//! Pulse/PWL/damped-sine sources, sine sources whose frequency is not
//! `1/period`, AC-phasor-only drive, circuits with no periodic source
//! (autonomous circuits belong to PSS), Verilog-A elements, BSIM4
//! elements (their charges arrive in a later phase), and Level-1
//! MOSFETs carrying capacitances are all rejected by name before any
//! solve.

use std::collections::BTreeMap;

use crate::{
    AccuracyMode, AccuracySettings, Circuit, Complex, Element, GMIN, SimError, Waveform,
    diode_current_at_temperature, invalid,
    linalg::{Matrix, solve_real},
    mosfet_operating_point_at_temperature,
};

/// Hard cap on the harmonic block size `(2H + 1) * n` (circuit unknowns
/// `n`). The dense block Newton system is at most this large.
pub(crate) const HB_MAX_BLOCK_SIZE: usize = 900;

/// Largest supported harmonic count.
const HB_MAX_HARMONICS: usize = 10;

/// Sanity caps on the iteration/evaluation budgets.
const HB_MAX_NEWTON_ITERATIONS_CAP: usize = 10_000;
const HB_MAX_EVALUATIONS_CAP: usize = 100_000;

/// Options for [`Circuit::harmonic_balance`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HbOptions {
    /// Stimulus period in seconds. Every sine source must have
    /// frequency `1/period` (relative tolerance 1e-9).
    pub period: f64,
    /// Number of retained harmonics `H` (1..=10).
    pub harmonics: usize,
    /// Cap on block Newton updates (accepted steps), summed over the
    /// harmonic-continuation stages.
    pub max_newton_iterations: usize,
    /// Cap on residual evaluations (Newton base/trial evaluations plus
    /// the final alias self-check evaluation).
    pub max_evaluations: usize,
}

impl Default for HbOptions {
    /// Defaults: `period = 1 ms` and `harmonics = 5` are placeholders a
    /// caller normally overrides; `max_newton_iterations = 25` and
    /// `max_evaluations = 1000` mirror the PSS budgets.
    fn default() -> Self {
        HbOptions {
            period: 1.0e-3,
            harmonics: 5,
            max_newton_iterations: 25,
            max_evaluations: 1_000,
        }
    }
}

impl HbOptions {
    /// Validates the scalar options against the circuit unknown count
    /// `n`, including the hard block cap `(2H + 1) * n <= 900`.
    pub(crate) fn validate(&self, unknowns: usize) -> Result<(), SimError> {
        if !self.period.is_finite() || self.period <= 0.0 {
            return Err(invalid(format!(
                "HB period must be finite and positive (seconds), got {:e}",
                self.period
            )));
        }
        if self.harmonics == 0 || self.harmonics > HB_MAX_HARMONICS {
            return Err(invalid(format!(
                "HB harmonics must be between 1 and {HB_MAX_HARMONICS}, got {}",
                self.harmonics
            )));
        }
        if self.max_newton_iterations == 0 {
            return Err(invalid("HB max_newton_iterations must be positive"));
        }
        if self.max_newton_iterations > HB_MAX_NEWTON_ITERATIONS_CAP {
            return Err(invalid(format!(
                "HB max_newton_iterations {} exceeds the cap {}",
                self.max_newton_iterations, HB_MAX_NEWTON_ITERATIONS_CAP
            )));
        }
        if self.max_evaluations == 0 {
            return Err(invalid("HB max_evaluations must be positive"));
        }
        if self.max_evaluations > HB_MAX_EVALUATIONS_CAP {
            return Err(invalid(format!(
                "HB max_evaluations {} exceeds the cap {}",
                self.max_evaluations, HB_MAX_EVALUATIONS_CAP
            )));
        }
        let blocks = 2 * self.harmonics + 1;
        let block_size = blocks.checked_mul(unknowns);
        match block_size {
            Some(size) if size <= HB_MAX_BLOCK_SIZE => Ok(()),
            Some(size) => Err(invalid(format!(
                "HB block size (2H+1)*n = {blocks}*{unknowns} = {size} exceeds the hard \
                 block cap {HB_MAX_BLOCK_SIZE} (harmonics = {}, circuit unknowns = {}); \
                 reduce harmonics or the circuit size",
                self.harmonics, unknowns
            ))),
            None => Err(invalid(format!(
                "HB block size (2H+1)*n with harmonics = {} and circuit unknowns = {} \
                 exceeds the hard block cap {HB_MAX_BLOCK_SIZE}",
                self.harmonics, unknowns
            ))),
        }
    }

    /// Number of time samples `M = 3 * (2H + 1)` for these options.
    fn samples(&self) -> usize {
        3 * (2 * self.harmonics + 1)
    }
}

/// Result of a converged harmonic-balance run.
///
/// `times` spans `[0, period]` on an output grid of
/// `samples_per_period + 1` points (the reconstruction grid includes
/// the `t = period` endpoint), and `traces` has one entry per node
/// (ground included as all-zero), exactly like [`crate::PssSolution`].
/// `newton_iterations` counts accepted block Newton updates summed
/// over the continuation stages, `residual_ratio` is the final
/// weighted max residual ratio (at most one on success), and
/// `tail_ratio` is the highest-harmonic guard ratio (see
/// [`Circuit::harmonic_balance`]; reported by the same formula at
/// `H = 1`, where it compares the driven fundamental to itself and is
/// therefore not an acceptance gate).
#[derive(Debug, Clone, PartialEq)]
pub struct HbSolution {
    pub times: Vec<f64>,
    pub traces: BTreeMap<String, Vec<f64>>,
    pub period: f64,
    pub harmonics: usize,
    pub samples_per_period: usize,
    pub newton_iterations: usize,
    pub residual_ratio: f64,
    pub tail_ratio: f64,
}

impl HbSolution {
    /// One node's waveform over `[0, period]`.
    pub fn trace(&self, node: &str) -> Result<&[f64], SimError> {
        self.traces
            .get(node)
            .map(Vec::as_slice)
            .ok_or_else(|| invalid(format!("unknown node '{node}'")))
    }
}

/// Precomputed linear stamps and source harmonics for one circuit.
///
/// `linear_g` is the conductive part `G` and `linear_susc` the
/// susceptance coefficient `S` such that the stamp at harmonic `k` is
/// `G + j (k w0) S` (capacitors contribute `C` to `S`, inductors
/// `-L` on their branch diagonal; resistors, branch couplings and the
/// `GMIN` shunt contribute to `G`). `source_rhs` holds the analytic
/// source harmonic coefficients in harmonic-major order at the target
/// harmonic count; smaller continuation stages use its prefix.
struct HbContext {
    period: f64,
    omega0: f64,
    unknowns: usize,
    voltage_unknowns: usize,
    node_count: usize,
    temperature_k: f64,
    linear_g: Matrix<f64>,
    linear_susc: Matrix<f64>,
    source_rhs: Vec<f64>,
    has_nonlinear: bool,
}

impl HbContext {
    /// Harmonic blocks `2H + 1` for a stage of `harmonics` harmonics.
    fn blocks(harmonics: usize) -> usize {
        2 * harmonics + 1
    }

    /// Source RHS prefix for a stage of `harmonics` harmonics.
    fn rhs_prefix(&self, harmonics: usize) -> &[f64] {
        &self.source_rhs[..Self::blocks(harmonics) * self.unknowns]
    }
}

/// Hand-rolled DFT/IDFT tables for `samples` time samples and
/// `harmonics` harmonics.
///
/// IDFT (harmonic-major coefficients to time samples):
/// `x_m = X0 + sum_k (Xkc cos(k theta_m) + Xks sin(k theta_m))` with
/// `theta_m = 2 pi m / M`. DFT (time samples to coefficients):
/// `F0 = (1/M) sum_m f_m`, `Fkc = (2/M) sum_m f_m cos(k theta_m)`,
/// `Fks = (2/M) sum_m f_m sin(k theta_m)`. The tables store the
/// per-block coefficients of both directions.
struct DftTables {
    samples: usize,
    cos: Vec<Vec<f64>>,
    sin: Vec<Vec<f64>>,
}

impl DftTables {
    fn new(samples: usize, harmonics: usize) -> Self {
        let mut cos = Vec::with_capacity(samples);
        let mut sin = Vec::with_capacity(samples);
        for m in 0..samples {
            let theta = 2.0 * std::f64::consts::PI * m as f64 / samples as f64;
            let mut row_cos = Vec::with_capacity(harmonics);
            let mut row_sin = Vec::with_capacity(harmonics);
            for k in 1..=harmonics {
                row_cos.push((k as f64 * theta).cos());
                row_sin.push((k as f64 * theta).sin());
            }
            cos.push(row_cos);
            sin.push(row_sin);
        }
        DftTables { samples, cos, sin }
    }

    /// `(harmonic k, is_sine)` for a harmonic-major block index.
    fn block_parts(block: usize) -> (usize, bool) {
        if block == 0 {
            (0, false)
        } else if block % 2 == 1 {
            (block.div_ceil(2), false)
        } else {
            (block / 2, true)
        }
    }

    /// DFT coefficient of `block` at sample `m`.
    fn dft_coeff(&self, block: usize, m: usize) -> f64 {
        let (k, is_sine) = Self::block_parts(block);
        if k == 0 {
            1.0 / self.samples as f64
        } else if is_sine {
            2.0 / self.samples as f64 * self.sin[m][k - 1]
        } else {
            2.0 / self.samples as f64 * self.cos[m][k - 1]
        }
    }

    /// IDFT coefficient of `block` at sample `m`.
    fn idft_coeff(&self, block: usize, m: usize) -> f64 {
        let (k, is_sine) = Self::block_parts(block);
        if k == 0 {
            1.0
        } else if is_sine {
            self.sin[m][k - 1]
        } else {
            self.cos[m][k - 1]
        }
    }
}

/// Evaluates `x(t_m)` (flat `M * n`) from harmonic-major coefficients.
fn idft_to_samples(
    coefficients: &[f64],
    harmonics: usize,
    unknowns: usize,
    tables: &DftTables,
) -> Vec<f64> {
    let mut samples = vec![0.0; tables.samples * unknowns];
    for m in 0..tables.samples {
        for i in 0..unknowns {
            let mut value = coefficients[i];
            for k in 1..=harmonics {
                value += coefficients[(2 * k - 1) * unknowns + i] * tables.cos[m][k - 1];
                value += coefficients[(2 * k) * unknowns + i] * tables.sin[m][k - 1];
            }
            samples[m * unknowns + i] = value;
        }
    }
    samples
}

/// Evaluates harmonic-major coefficients from time samples (flat
/// `M * n`).
fn dft_from_samples(
    samples: &[f64],
    harmonics: usize,
    unknowns: usize,
    tables: &DftTables,
) -> Vec<f64> {
    let blocks = HbContext::blocks(harmonics);
    let mut coefficients = vec![0.0; blocks * unknowns];
    for block in 0..blocks {
        for i in 0..unknowns {
            let mut sum = 0.0;
            for m in 0..tables.samples {
                sum += tables.dft_coeff(block, m) * samples[m * unknowns + i];
            }
            coefficients[block * unknowns + i] = sum;
        }
    }
    coefficients
}

/// One harmonic-balance residual evaluation: the residual vector, its
/// Jacobian (`L + DFT * blockdiag(J_m) * IDFT`), and the linearised
/// right-hand side that the engine's Newton row scales are computed
/// against (`B - DFT(I_nl - J_m x_m)` per sample, so that
/// `J X - rhs_equiv` is the residual).
struct HbEvaluation {
    residual: Vec<f64>,
    jacobian: Matrix<f64>,
    rhs_equiv: Vec<f64>,
}

/// Node voltage of a per-sample unknown vector (ground reads zero).
fn sample_node_voltage(x: &[f64], node_count: usize, node: usize) -> f64 {
    if node == 0 || node >= node_count {
        0.0
    } else {
        x[node - 1]
    }
}

/// Evaluates the HB residual and Jacobian at harmonic coefficients
/// `x` for a stage of `harmonics` harmonics on the sample grid of
/// `tables`.
fn hb_evaluate(
    circuit: &Circuit,
    context: &HbContext,
    x: &[f64],
    harmonics: usize,
    tables: &DftTables,
) -> HbEvaluation {
    let n = context.unknowns;
    let blocks = HbContext::blocks(harmonics);
    let size = blocks * n;
    let node_count = context.node_count;
    let rhs = context.rhs_prefix(harmonics);

    // Time samples and per-sample nonlinear currents/Jacobians.
    let samples = idft_to_samples(x, harmonics, n, tables);
    let mut nonlinear_samples = vec![0.0; tables.samples * n];
    let mut nonlinear_minus_jx = vec![0.0; tables.samples * n];
    let mut sample_jacobians: Vec<Matrix<f64>> = Vec::new();
    if context.has_nonlinear {
        sample_jacobians.reserve(tables.samples);
        for m in 0..tables.samples {
            let xm = &samples[m * n..(m + 1) * n];
            let mut jm: Matrix<f64> = Matrix::zeros(n);
            let mut current = vec![0.0; n];
            for element in circuit.elements() {
                match element {
                    Element::Diode {
                        anode,
                        cathode,
                        model,
                        ..
                    } => {
                        let v = sample_node_voltage(xm, node_count, *anode)
                            - sample_node_voltage(xm, node_count, *cathode);
                        let (value, conductance) =
                            diode_current_at_temperature(v, model, context.temperature_k);
                        // The evaluator caps its exponential at a
                        // critical voltage (and floors the exponent
                        // argument); outside the uncapped region the
                        // returned conductance is the stamp
                        // linearisation, not the derivative of the
                        // returned (capped) current. The residual
                        // Jacobian is the derivative of the residual
                        // actually evaluated (the G0 check is a
                        // finite-difference derivative), so the
                        // Jacobian conductance is zero where the cap
                        // is active and the returned conductance
                        // elsewhere.
                        let saturation =
                            model.saturation_current_at_temperature(context.temperature_k);
                        let vt = model.emission * model.thermal_voltage;
                        let jac_conductance = if saturation > 0.0 && vt > 0.0 {
                            let vcrit = vt * (vt / (2.0_f64.sqrt() * saturation)).ln();
                            if v > vcrit || v < -100.0 * vt {
                                0.0
                            } else {
                                conductance
                            }
                        } else {
                            conductance
                        };
                        for (row_node, sign) in [(*anode, 1.0), (*cathode, -1.0)] {
                            if row_node == 0 || row_node >= node_count {
                                continue;
                            }
                            current[row_node - 1] += sign * value;
                            if *anode > 0 && *anode < node_count {
                                jm.add(row_node - 1, *anode - 1, sign * jac_conductance);
                            }
                            if *cathode > 0 && *cathode < node_count {
                                jm.add(row_node - 1, *cathode - 1, -sign * jac_conductance);
                            }
                        }
                    }
                    Element::Mosfet {
                        drain,
                        gate,
                        source,
                        bulk,
                        width,
                        length,
                        model,
                        ..
                    } => {
                        // Bare Level-1 conduction only (capacitance
                        // cards were rejected up front): the drain
                        // current and its terminal derivatives come
                        // from the existing pure evaluator, whose
                        // polarity/reverse swap is the forward-frame
                        // mirror the DC/transient stamps use. Gate and
                        // bulk conduction currents are exactly zero.
                        let vd = sample_node_voltage(xm, node_count, *drain);
                        let vg = sample_node_voltage(xm, node_count, *gate);
                        let vs = sample_node_voltage(xm, node_count, *source);
                        let vb = sample_node_voltage(xm, node_count, *bulk);
                        let point = mosfet_operating_point_at_temperature(
                            vd,
                            vg,
                            vs,
                            vb,
                            *width,
                            *length,
                            model,
                            context.temperature_k,
                        );
                        let derivatives = [
                            point.gds,
                            point.gm,
                            -(point.gm + point.gds + point.gmb),
                            point.gmb,
                        ];
                        let terminals = [*drain, *gate, *source, *bulk];
                        for (row_node, sign, value) in [
                            (*drain, 1.0, point.current),
                            (*source, -1.0, -point.current),
                        ] {
                            if row_node == 0 || row_node >= node_count {
                                continue;
                            }
                            current[row_node - 1] += value;
                            for (terminal, derivative) in terminals.iter().zip(derivatives.iter()) {
                                if *terminal > 0 && *terminal < node_count {
                                    jm.add(row_node - 1, *terminal - 1, sign * derivative);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            for i in 0..n {
                nonlinear_samples[m * n + i] = current[i];
                let jx: f64 = xm
                    .iter()
                    .enumerate()
                    .map(|(j, value)| jm.get(i, j) * value)
                    .sum();
                nonlinear_minus_jx[m * n + i] = current[i] - jx;
            }
            sample_jacobians.push(jm);
        }
    }

    let nonlinear_harmonics = dft_from_samples(&nonlinear_samples, harmonics, n, tables);
    let diff_harmonics = dft_from_samples(&nonlinear_minus_jx, harmonics, n, tables);

    // Residual: linear blocks plus nonlinear DFT minus source RHS.
    let mut residual = vec![0.0; size];
    for index in 0..size {
        residual[index] = nonlinear_harmonics[index] - rhs[index];
    }
    let g = &context.linear_g;
    let s = &context.linear_susc;
    for (i, entry) in residual.iter_mut().take(n).enumerate() {
        let mut sum = 0.0;
        for (j, value) in x.iter().take(n).enumerate() {
            sum += g.get(i, j) * value;
        }
        *entry += sum;
    }
    for k in 1..=harmonics {
        let factor = k as f64 * context.omega0;
        let cos_block = (2 * k - 1) * n;
        let sin_block = (2 * k) * n;
        for i in 0..n {
            let mut cos_sum = 0.0;
            let mut sin_sum = 0.0;
            for j in 0..n {
                let gv = g.get(i, j);
                let bv = factor * s.get(i, j);
                cos_sum += gv * x[cos_block + j] + bv * x[sin_block + j];
                sin_sum += -bv * x[cos_block + j] + gv * x[sin_block + j];
            }
            residual[cos_block + i] += cos_sum;
            residual[sin_block + i] += sin_sum;
        }
    }

    // Jacobian: linear blocks, then the DFT * blockdiag(J_m) * IDFT
    // conversion of the per-sample nonlinear Jacobians.
    let mut jacobian: Matrix<f64> = Matrix::zeros(size);
    for i in 0..n {
        for j in 0..n {
            jacobian.set(i, j, g.get(i, j));
        }
    }
    for k in 1..=harmonics {
        let factor = k as f64 * context.omega0;
        let cos_block = 2 * k - 1;
        let sin_block = 2 * k;
        for i in 0..n {
            for j in 0..n {
                let gv = g.get(i, j);
                let bv = factor * s.get(i, j);
                jacobian.set(cos_block * n + i, cos_block * n + j, gv);
                jacobian.set(cos_block * n + i, sin_block * n + j, bv);
                jacobian.set(sin_block * n + i, cos_block * n + j, -bv);
                jacobian.set(sin_block * n + i, sin_block * n + j, gv);
            }
        }
    }
    if context.has_nonlinear {
        for (m, jm) in sample_jacobians.iter().enumerate() {
            for row_block in 0..blocks {
                let dft = tables.dft_coeff(row_block, m);
                if dft == 0.0 {
                    continue;
                }
                for column_block in 0..blocks {
                    let scale = dft * tables.idft_coeff(column_block, m);
                    if scale == 0.0 {
                        continue;
                    }
                    for i in 0..n {
                        for j in 0..n {
                            let value = jm.get(i, j);
                            if value != 0.0 {
                                jacobian.add(
                                    row_block * n + i,
                                    column_block * n + j,
                                    scale * value,
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    let mut rhs_equiv = vec![0.0; size];
    for index in 0..size {
        rhs_equiv[index] = rhs[index] - diff_harmonics[index];
    }

    HbEvaluation {
        residual,
        jacobian,
        rhs_equiv,
    }
}

/// Weighted max residual ratio `|R_i| / (tol_i + reltol * scale_i)`,
/// where the row scale is `sum_j |J_ij x_j| + |rhs_equiv_i|` (the
/// engine Newton pattern) and `tol_i` is `abstol` for a node (current)
/// row and `vntol` for a branch (voltage) row. Convergence is a ratio
/// at most one.
fn hb_weighted_ratio(
    x: &[f64],
    evaluation: &HbEvaluation,
    context: &HbContext,
    settings: &AccuracySettings,
) -> f64 {
    let n = context.unknowns;
    let size = x.len();
    let mut worst = 0.0f64;
    for row in 0..size {
        let mut scale = evaluation.rhs_equiv[row].abs();
        for (column, value) in x.iter().enumerate() {
            scale += (evaluation.jacobian.get(row, column) * value).abs();
        }
        let tol = if row % n < context.voltage_unknowns {
            settings.abstol
        } else {
            settings.vntol
        };
        let magnitude = evaluation.residual[row].abs();
        let denominator = tol + settings.reltol * scale;
        let ratio = if !magnitude.is_finite() {
            f64::INFINITY
        } else if denominator > 0.0 {
            magnitude / denominator
        } else if magnitude == 0.0 {
            0.0
        } else {
            f64::INFINITY
        };
        worst = worst.max(ratio);
    }
    worst
}

/// Tail-guard ratio: per unknown, the larger highest-harmonic
/// coefficient (cos/sin at `k = harmonics`) over
/// `tol + reltol * max_k |x_k|`, with `tol` by unknown kind
/// (`vntol` for node voltages, `abstol` for branch currents).
fn hb_tail_ratio(
    x: &[f64],
    harmonics: usize,
    context: &HbContext,
    settings: &AccuracySettings,
) -> f64 {
    let n = context.unknowns;
    let blocks = HbContext::blocks(harmonics);
    let mut worst = 0.0f64;
    for i in 0..n {
        let mut scale = 0.0f64;
        for block in 0..blocks {
            scale = scale.max(x[block * n + i].abs());
        }
        let tail = x[(2 * harmonics - 1) * n + i]
            .abs()
            .max(x[(2 * harmonics) * n + i].abs());
        let tol = if i < context.voltage_unknowns {
            settings.vntol
        } else {
            settings.abstol
        };
        let denominator = tol + settings.reltol * scale;
        let ratio = if !tail.is_finite() {
            f64::INFINITY
        } else if denominator > 0.0 {
            tail / denominator
        } else if tail == 0.0 {
            0.0
        } else {
            f64::INFINITY
        };
        worst = worst.max(ratio);
    }
    worst
}

/// Stamps a conductance pattern into a real matrix (the `Matrix`
/// analogue of the engine's `add_g`).
fn add_g_pattern(matrix: &mut Matrix<f64>, node_count: usize, a: usize, b: usize, value: f64) {
    if a > 0 && a < node_count {
        matrix.add(a - 1, a - 1, value);
    }
    if b > 0 && b < node_count {
        matrix.add(b - 1, b - 1, value);
    }
    if a > 0 && b > 0 && a < node_count && b < node_count {
        matrix.add(a - 1, b - 1, -value);
        matrix.add(b - 1, a - 1, -value);
    }
}

/// Stamps a voltage-branch coupling (`v(a) - v(b)`, branch row `row`)
/// into the conductive matrix.
fn stamp_branch_coupling(
    matrix: &mut Matrix<f64>,
    node_count: usize,
    a: usize,
    b: usize,
    row: usize,
) {
    if a > 0 && a < node_count {
        matrix.add(a - 1, row, 1.0);
        matrix.add(row, a - 1, 1.0);
    }
    if b > 0 && b < node_count {
        matrix.add(b - 1, row, -1.0);
        matrix.add(row, b - 1, -1.0);
    }
}

/// Analytic harmonic coefficients `(DC, cos1, sin1)` of one
/// independent source, with the named HB rejections for its waveform
/// kind. Returns whether the source is a periodic (sine) source.
fn hb_source_coefficients(
    name: &str,
    dc: f64,
    ac: Complex,
    waveform: &Option<Waveform>,
    period: f64,
    omega0: f64,
) -> Result<((f64, f64, f64), bool), SimError> {
    match waveform {
        None => {
            if ac.re != 0.0 || ac.im != 0.0 {
                return Err(invalid(format!(
                    "HB rejects AC-phasor-only source '{name}': its ac phasor \
                     ({:e}, {:e}) is set with no time-domain waveform; HB is \
                     driven by periodic time-domain sources, not small-signal \
                     phasors (use a sine waveform, or AC analysis for phasors)",
                    ac.re, ac.im
                )));
            }
            Ok(((dc, 0.0, 0.0), false))
        }
        Some(Waveform::Sine {
            offset,
            amplitude,
            frequency,
            delay,
            damping,
        }) => {
            if *damping != 0.0 {
                return Err(invalid(format!(
                    "damped sine source '{name}' is not periodic (nonzero or \
                     non-finite damping {damping:e}); HB supports only undamped \
                     sine sources"
                )));
            }
            if !frequency.is_finite() || *frequency <= 0.0 {
                return Err(invalid(format!(
                    "sine source '{name}' is not periodic for HB: its frequency \
                     must be finite and positive, got {frequency:e}"
                )));
            }
            if !delay.is_finite() || *delay < 0.0 {
                return Err(invalid(format!(
                    "sine source '{name}' delay must be finite and non-negative \
                     for HB, got {delay:e}"
                )));
            }
            if !offset.is_finite() || !amplitude.is_finite() {
                return Err(invalid(format!(
                    "sine source '{name}' offset and amplitude must be finite \
                     for HB, got offset {offset:e} and amplitude {amplitude:e}"
                )));
            }
            let expected = 1.0 / period;
            if (frequency - expected).abs() > 1e-9 * expected.abs().max(frequency.abs()) {
                return Err(invalid(format!(
                    "HB sine source '{name}' frequency {frequency:e} Hz does not \
                     match 1/period ({expected:e} Hz for period {period:e} s) \
                     within relative tolerance 1e-9; single-tone HB requires \
                     every sine source at the HB fundamental"
                )));
            }
            let phase = omega0 * delay;
            Ok((
                (*offset, -amplitude * phase.sin(), amplitude * phase.cos()),
                true,
            ))
        }
        Some(Waveform::Pulse { .. }) => Err(invalid(format!(
            "HB does not support pulse source '{name}': a pulse waveform is not \
             a single sine fundamental; use PSS or transient for pulse-driven \
             periodic steady state"
        ))),
        Some(Waveform::Pwl { .. }) => Err(invalid(format!(
            "HB does not support PWL source '{name}': a pwl waveform is not a \
             single sine fundamental over a fixed period"
        ))),
    }
}

/// Newton budgets spent so far, threaded through the continuation.
#[derive(Default)]
struct HbCounters {
    newton_iterations: usize,
    evaluations: usize,
    best_ratio: f64,
}

impl HbCounters {
    fn note_ratio(&mut self, ratio: f64) {
        if ratio < self.best_ratio {
            self.best_ratio = ratio;
        }
    }
}

/// The named budget-exhausted HB failure, listing the Newton
/// iterations, evaluations, and best residual ratio seen.
fn hb_budget_error(options: &HbOptions, counters: &HbCounters, harmonics: usize) -> SimError {
    invalid(format!(
        "HB Newton did not converge: budget exhausted after \
         evaluations = {} (max_evaluations = {}), newton_iterations = {} \
         (max_newton_iterations = {}), best residual_ratio = {:e} at \
         harmonics = {}",
        counters.evaluations,
        options.max_evaluations,
        counters.newton_iterations,
        options.max_newton_iterations,
        counters.best_ratio,
        harmonics
    ))
}

impl Circuit {
    /// Builds the HB context: validates options, applies the named
    /// rejections, and stamps the linear blocks and source harmonics.
    fn hb_context(&self, options: &HbOptions) -> Result<HbContext, SimError> {
        let voltage_unknowns = self.node_names().len() - 1;
        let branch_count = self
            .elements()
            .iter()
            .filter(|element| {
                matches!(
                    element,
                    Element::VoltageSource { .. } | Element::Inductor { .. }
                )
            })
            .count();
        let unknowns = voltage_unknowns + branch_count;
        options.validate(unknowns)?;

        let node_count = self.node_names().len();
        let omega0 = 2.0 * std::f64::consts::PI / options.period;
        let mut linear_g: Matrix<f64> = Matrix::zeros(unknowns);
        let mut linear_susc: Matrix<f64> = Matrix::zeros(unknowns);
        let mut source_rhs = vec![0.0; HbContext::blocks(options.harmonics) * unknowns];
        let mut branch = 0usize;
        let mut periodic_sources = 0usize;
        let mut has_nonlinear = false;

        for element in self.elements() {
            match element {
                Element::Resistor {
                    name: _,
                    a,
                    b,
                    resistance,
                } => {
                    add_g_pattern(&mut linear_g, node_count, *a, *b, 1.0 / resistance);
                }
                Element::Capacitor {
                    name: _,
                    a,
                    b,
                    capacitance,
                } => {
                    add_g_pattern(&mut linear_susc, node_count, *a, *b, *capacitance);
                }
                Element::Inductor {
                    name: _,
                    a,
                    b,
                    inductance,
                } => {
                    let row = voltage_unknowns + branch;
                    stamp_branch_coupling(&mut linear_g, node_count, *a, *b, row);
                    linear_susc.add(row, row, -inductance);
                    branch += 1;
                }
                Element::VoltageSource {
                    name,
                    positive,
                    negative,
                    dc,
                    ac,
                    waveform,
                } => {
                    let ((dc_coeff, cos1, sin1), periodic) =
                        hb_source_coefficients(name, *dc, *ac, waveform, options.period, omega0)?;
                    periodic_sources += periodic as usize;
                    let row = voltage_unknowns + branch;
                    stamp_branch_coupling(&mut linear_g, node_count, *positive, *negative, row);
                    source_rhs[row] += dc_coeff;
                    source_rhs[unknowns + row] += cos1;
                    source_rhs[2 * unknowns + row] += sin1;
                    branch += 1;
                }
                Element::CurrentSource {
                    name,
                    positive,
                    negative,
                    dc,
                    ac,
                    waveform,
                } => {
                    let ((dc_coeff, cos1, sin1), periodic) =
                        hb_source_coefficients(name, *dc, *ac, waveform, options.period, omega0)?;
                    periodic_sources += periodic as usize;
                    for (node, sign) in [(*positive, 1.0), (*negative, -1.0)] {
                        if node == 0 || node >= node_count {
                            continue;
                        }
                        let index = node - 1;
                        source_rhs[index] += sign * dc_coeff;
                        source_rhs[unknowns + index] += sign * cos1;
                        source_rhs[2 * unknowns + index] += sign * sin1;
                    }
                }
                Element::Diode { .. } => {
                    has_nonlinear = true;
                }
                Element::Mosfet { name, model, .. } => {
                    if model.has_capacitances() {
                        return Err(invalid(format!(
                            "HB does not support Level-1 MOSFET '{name}' with \
                             capacitances: its terminal charges are not part of \
                             this conduction-only HB phase (dropping the charges \
                             would be dishonest); use a capacitance-free card, \
                             or PSS/transient for charge-bearing devices"
                        )));
                    }
                    has_nonlinear = true;
                }
                Element::Bsim4Mosfet { name, .. } => {
                    return Err(invalid(format!(
                        "HB does not support BSIM4 element '{name}': BSIM4 \
                         charges are not part of this conduction-only HB phase \
                         (they arrive in a later phase); use PSS/transient for \
                         BSIM4 devices"
                    )));
                }
                Element::VerilogA { name, .. } => {
                    return Err(invalid(format!(
                        "HB does not support Verilog-A element '{name}': a \
                         Verilog-A instance is not a conduction-only device of \
                         this HB phase (its committed dynamic state is not \
                         part of the harmonic unknown vector)"
                    )));
                }
            }
        }
        if periodic_sources == 0 {
            return Err(invalid(
                "no periodic source: autonomous circuits are not supported by \
                 HB; use autonomous PSS (Circuit::periodic_steady_state_autonomous) \
                 for free-running oscillators",
            ));
        }
        // GMIN shunt to ground on every node, at every harmonic.
        for node in 1..node_count {
            linear_g.add(node - 1, node - 1, GMIN);
        }

        Ok(HbContext {
            period: options.period,
            omega0,
            unknowns,
            voltage_unknowns,
            node_count,
            temperature_k: self.effective_temperature_k(),
            linear_g,
            linear_susc,
            source_rhs,
            has_nonlinear,
        })
    }

    /// Harmonic balance of a single-tone driven circuit.
    ///
    /// Solves the truncated balance equations (see the module
    /// documentation) by block Newton iteration with harmonic
    /// continuation `H = 1 -> options.harmonics` (zero-padded between
    /// stages), seeded with the operating point in the DC block and
    /// zero harmonics. Backtracking halving (at most 20 halvings)
    /// accepts only a strictly decreasing weighted residual ratio.
    ///
    /// Acceptance at the target harmonic count is the weighted max
    /// residual ratio at most one, the tail guard (highest retained
    /// harmonic at most one weighted tolerance; skipped as a gate at
    /// `H = 1`, where the highest harmonic is the driven fundamental
    /// itself, though `tail_ratio` is still reported), and an alias
    /// self-check recomputing the residual at `2M` samples. Every
    /// failure is a named non-convergence error (budget exhausted,
    /// harmonics truncated, or oversampling insufficient), never a
    /// silent answer. The named scope rejections are listed in the
    /// module documentation.
    pub fn harmonic_balance(
        &self,
        options: &HbOptions,
        accuracy: AccuracyMode,
    ) -> Result<HbSolution, SimError> {
        let context = self.hb_context(options)?;
        let settings = accuracy.settings();
        let n = context.unknowns;

        let seed = self
            .operating_point_with_accuracy(accuracy)
            .map_err(|failure| failure.error)?
            .solution
            .x();
        if seed.len() != n {
            return Err(invalid(format!(
                "HB operating-point seed has {} unknowns, expected {n}",
                seed.len()
            )));
        }

        let mut counters = HbCounters {
            newton_iterations: 0,
            evaluations: 0,
            best_ratio: f64::INFINITY,
        };
        let mut x: Vec<f64> = vec![0.0; HbContext::blocks(1) * n];
        x[..n].copy_from_slice(&seed);

        let mut final_ratio = f64::INFINITY;
        let mut final_tail = f64::INFINITY;
        for stage in 1..=options.harmonics {
            if stage > 1 {
                let mut padded = vec![0.0; HbContext::blocks(stage) * n];
                padded[..x.len()].copy_from_slice(&x);
                x = padded;
            }
            let ratio =
                self.hb_solve_stage(&context, options, &settings, stage, &mut x, &mut counters)?;
            let is_final = stage == options.harmonics;
            if !is_final {
                continue;
            }
            final_ratio = ratio;
            final_tail = hb_tail_ratio(&x, stage, &context, &settings);
            // The tail guard tests spectral decay at the truncation
            // boundary. At H = 1 that boundary is the driven
            // fundamental itself, so the guard is descriptive there
            // (still reported in tail_ratio) and not a gate; the
            // residual and alias checks below still gate.
            if stage >= 2 && final_tail > 1.0 {
                return Err(invalid(format!(
                    "HB did not converge: harmonics truncated at harmonics = {} \
                     (tail_ratio = {final_tail:e} exceeds 1; the highest retained \
                     harmonic is still above the requested accuracy) after \
                     newton_iterations = {}, evaluations = {}, residual_ratio = \
                     {:e}; increase harmonics (raise H)",
                    options.harmonics,
                    counters.newton_iterations,
                    counters.evaluations,
                    final_ratio
                )));
            }
            // Alias self-check: recompute the residual of the accepted
            // coefficients on a twice-denser sample grid.
            let samples = options.samples();
            let alias_tables = DftTables::new(2 * samples, stage);
            let alias_evaluation = self.hb_evaluate_counted(
                &context,
                options,
                stage,
                &x,
                &alias_tables,
                &mut counters,
            )?;
            let alias_ratio = hb_weighted_ratio(&x, &alias_evaluation, &context, &settings);
            counters.note_ratio(alias_ratio);
            if alias_ratio > 1.0 {
                return Err(invalid(format!(
                    "HB did not converge: oversampling insufficient at harmonics \
                     = {} (alias self-check at {} samples gives weighted \
                     residual ratio {alias_ratio:e} > 1) after \
                     newton_iterations = {}, evaluations = {}, \
                     residual_ratio = {final_ratio:e}; raise harmonics \
                     (increase H, which also raises the sample count)",
                    options.harmonics,
                    2 * samples,
                    counters.newton_iterations,
                    counters.evaluations
                )));
            }
        }

        // Reconstruct traces on the output grid (samples + endpoint).
        let samples_per_period = options.samples();
        let mut times = Vec::with_capacity(samples_per_period + 1);
        for step in 0..=samples_per_period {
            if step == samples_per_period {
                times.push(context.period);
            } else {
                times.push(step as f64 * context.period / samples_per_period as f64);
            }
        }
        let mut traces: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for (node_index, name) in self.node_names().iter().enumerate() {
            if node_index == 0 {
                traces.insert(name.clone(), vec![0.0; samples_per_period + 1]);
                continue;
            }
            let unknown = node_index - 1;
            let mut values = Vec::with_capacity(samples_per_period + 1);
            for step in 0..=samples_per_period {
                let theta = 2.0 * std::f64::consts::PI * step as f64 / samples_per_period as f64;
                let mut value = x[unknown];
                for k in 1..=options.harmonics {
                    value += x[(2 * k - 1) * n + unknown] * (k as f64 * theta).cos();
                    value += x[(2 * k) * n + unknown] * (k as f64 * theta).sin();
                }
                values.push(value);
            }
            traces.insert(name.clone(), values);
        }

        Ok(HbSolution {
            times,
            traces,
            period: context.period,
            harmonics: options.harmonics,
            samples_per_period,
            newton_iterations: counters.newton_iterations,
            residual_ratio: final_ratio,
            tail_ratio: final_tail,
        })
    }

    /// One counted residual evaluation (budget-checked).
    fn hb_evaluate_counted(
        &self,
        context: &HbContext,
        options: &HbOptions,
        harmonics: usize,
        x: &[f64],
        tables: &DftTables,
        counters: &mut HbCounters,
    ) -> Result<HbEvaluation, SimError> {
        if counters.evaluations >= options.max_evaluations {
            return Err(hb_budget_error(options, counters, harmonics));
        }
        counters.evaluations += 1;
        Ok(hb_evaluate(self, context, x, harmonics, tables))
    }

    /// Block Newton solve of one continuation stage: from `x` to a
    /// weighted residual ratio at most one, with backtracking that
    /// accepts only strictly decreasing ratios.
    fn hb_solve_stage(
        &self,
        context: &HbContext,
        options: &HbOptions,
        settings: &AccuracySettings,
        harmonics: usize,
        x: &mut Vec<f64>,
        counters: &mut HbCounters,
    ) -> Result<f64, SimError> {
        let tables = DftTables::new(3 * HbContext::blocks(harmonics), harmonics);
        let mut evaluation =
            self.hb_evaluate_counted(context, options, harmonics, x, &tables, counters)?;
        let mut ratio = hb_weighted_ratio(x, &evaluation, context, settings);
        counters.note_ratio(ratio);
        loop {
            if ratio <= 1.0 {
                return Ok(ratio);
            }
            if counters.newton_iterations >= options.max_newton_iterations {
                return Err(hb_budget_error(options, counters, harmonics));
            }
            let step = match solve_real(&evaluation.jacobian, &evaluation.residual) {
                Ok(step) => step,
                Err(message) => {
                    return Err(invalid(format!(
                        "HB Newton Jacobian is singular after \
                         newton_iterations = {}, evaluations = {}, best \
                         residual_ratio = {:e} at harmonics = {}: {message}",
                        counters.newton_iterations,
                        counters.evaluations,
                        counters.best_ratio,
                        harmonics
                    )));
                }
            };
            if step.iter().any(|value| !value.is_finite()) {
                return Err(invalid(format!(
                    "HB Newton Jacobian is singular: Newton step is non-finite \
                     after newton_iterations = {}, evaluations = {}, best \
                     residual_ratio = {:e} at harmonics = {}",
                    counters.newton_iterations,
                    counters.evaluations,
                    counters.best_ratio,
                    harmonics
                )));
            }

            // Backtracking: halve lambda until the weighted residual
            // ratio strictly decreases; only then is the step accepted.
            let mut lambda = 1.0f64;
            let mut accepted: Option<(Vec<f64>, HbEvaluation, f64)> = None;
            for _ in 0..=20 {
                let trial: Vec<f64> = x
                    .iter()
                    .zip(step.iter())
                    .map(|(value, delta)| value - lambda * delta)
                    .collect();
                if trial.iter().any(|value| !value.is_finite()) {
                    lambda *= 0.5;
                    continue;
                }
                let trial_evaluation = self
                    .hb_evaluate_counted(context, options, harmonics, &trial, &tables, counters)?;
                let trial_ratio = hb_weighted_ratio(&trial, &trial_evaluation, context, settings);
                counters.note_ratio(trial_ratio);
                if trial_ratio < ratio {
                    accepted = Some((trial, trial_evaluation, trial_ratio));
                    break;
                }
                lambda *= 0.5;
            }
            let Some((trial, trial_evaluation, trial_ratio)) = accepted else {
                return Err(invalid(format!(
                    "HB Newton line search did not converge: no backtracked \
                     step decreased the residual after newton_iterations = {}, \
                     evaluations = {}, best residual_ratio = {:e} at harmonics \
                     = {} (max_newton_iterations = {}, max_evaluations = {})",
                    counters.newton_iterations,
                    counters.evaluations,
                    counters.best_ratio,
                    harmonics,
                    options.max_newton_iterations,
                    options.max_evaluations
                )));
            };
            *x = trial;
            evaluation = trial_evaluation;
            ratio = trial_ratio;
            counters.newton_iterations += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic pattern values in a modest range (no RNG:
    /// reproducible finite-difference points).
    fn pattern(index: usize) -> f64 {
        0.37 * (1.3 * index as f64 + 0.2).sin() + 0.11 * (0.7 * index as f64).cos()
    }

    #[test]
    fn dft_idft_roundtrip() {
        let harmonics = 3;
        let unknowns = 4;
        let samples = 3 * (2 * harmonics + 1);
        let tables = DftTables::new(samples, harmonics);
        let coefficients: Vec<f64> = (0..(2 * harmonics + 1) * unknowns).map(pattern).collect();
        let time_samples = idft_to_samples(&coefficients, harmonics, unknowns, &tables);
        let recovered = dft_from_samples(&time_samples, harmonics, unknowns, &tables);
        let mut worst = 0.0f64;
        for (expected, actual) in coefficients.iter().zip(recovered.iter()) {
            worst = worst.max((expected - actual).abs());
        }
        println!("hb dft/idft roundtrip worst = {worst:e}");
        assert!(worst <= 1e-12, "roundtrip worst {worst:e}");
        // And the other direction: samples -> coefficients -> samples.
        let again = idft_to_samples(&recovered, harmonics, unknowns, &tables);
        let mut worst_time = 0.0f64;
        for (expected, actual) in time_samples.iter().zip(again.iter()) {
            worst_time = worst_time.max((expected - actual).abs());
        }
        println!("hb idft/dft roundtrip worst = {worst_time:e}");
        assert!(worst_time <= 1e-12, "time roundtrip worst {worst_time:e}");
    }

    #[test]
    fn options_validation_names_every_rule() {
        let base = HbOptions {
            period: 1.0e-3,
            harmonics: 5,
            max_newton_iterations: 25,
            max_evaluations: 1_000,
        };
        assert!(base.validate(3).is_ok());
        // Block cap at the boundary: (2*5+1)*81 = 891 <= 900 passes,
        // (2*5+1)*100 = 1100 fails by name on a fabricated unknown count.
        assert!(base.validate(81).is_ok());
        let error = base.validate(100).unwrap_err().to_string();
        println!("block cap: {error}");
        assert!(error.contains("block cap"), "{error}");
        assert!(error.contains("900"), "{error}");
        assert!(error.contains("1100"), "{error}");

        let cases: Vec<(HbOptions, &str)> = vec![
            (
                HbOptions {
                    period: -1.0,
                    ..base
                },
                "period must be finite and positive",
            ),
            (
                HbOptions {
                    period: f64::NAN,
                    ..base
                },
                "period must be finite and positive",
            ),
            (
                HbOptions {
                    harmonics: 0,
                    ..base
                },
                "harmonics must be between 1 and 10",
            ),
            (
                HbOptions {
                    harmonics: 11,
                    ..base
                },
                "harmonics must be between 1 and 10",
            ),
            (
                HbOptions {
                    max_newton_iterations: 0,
                    ..base
                },
                "max_newton_iterations must be positive",
            ),
            (
                HbOptions {
                    max_evaluations: 0,
                    ..base
                },
                "max_evaluations must be positive",
            ),
        ];
        for (options, needle) in cases {
            let error = options.validate(3).unwrap_err().to_string();
            assert!(error.contains(needle), "message lacks '{needle}': {error}");
        }
    }

    /// Small diode circuit for the Jacobian check: sine source into a
    /// resistor, diode shim to ground plus a load resistor and a
    /// capacitor. All diode sample voltages of the evaluation point
    /// below sit in (0.45, 0.65) V, inside the exponential region
    /// where the evaluator's conductance is the true derivative.
    fn diode_circuit() -> Circuit {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let out = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "V1",
            input,
            ground,
            Waveform::Sine {
                offset: 0.35,
                amplitude: 0.1,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", input, out, 1_000.0);
        circuit.diode("D1", out, ground, crate::DiodeModel::default());
        circuit.resistor("R2", out, ground, 1_000.0);
        circuit.capacitor("C1", out, ground, 1.0e-7);
        circuit
    }

    /// Central finite differences of the HB residual at `x` against
    /// the analytic Jacobian: returns `(worst_rel, worst_abs)` with
    /// `worst_rel` using the `|diff| / (1 + |fd|)` scaling.
    fn fd_worst(circuit: &Circuit, context: &HbContext, x: &[f64], harmonics: usize) -> (f64, f64) {
        let tables = DftTables::new(3 * HbContext::blocks(harmonics), harmonics);
        let evaluation = hb_evaluate(circuit, context, x, harmonics, &tables);
        let size = x.len();
        let mut worst_rel = 0.0f64;
        let mut worst_abs = 0.0f64;
        for column in 0..size {
            let eps = 1.0e-6 * x[column].abs().max(0.1);
            let mut perturbed_plus = x.to_vec();
            perturbed_plus[column] += eps;
            let mut perturbed_minus = x.to_vec();
            perturbed_minus[column] -= eps;
            let plus = hb_evaluate(circuit, context, &perturbed_plus, harmonics, &tables);
            let minus = hb_evaluate(circuit, context, &perturbed_minus, harmonics, &tables);
            for row in 0..size {
                let fd = (plus.residual[row] - minus.residual[row]) / (2.0 * eps);
                let analytic = evaluation.jacobian.get(row, column);
                let difference = (analytic - fd).abs();
                worst_abs = worst_abs.max(difference);
                worst_rel = worst_rel.max(difference / (1.0 + fd.abs()));
            }
        }
        (worst_rel, worst_abs)
    }

    #[test]
    fn residual_jacobian_matches_finite_differences() {
        let circuit = diode_circuit();
        let options = HbOptions {
            period: 1.0e-3,
            harmonics: 2,
            ..HbOptions::default()
        };
        let context = circuit.hb_context(&options).unwrap();
        let harmonics = 2;
        let n = context.unknowns;
        // Evaluation point: DC node coefficients near the diode bias,
        // small harmonic/branch perturbations (deterministic).
        let mut x = vec![0.0; HbContext::blocks(harmonics) * n];
        for block in 0..HbContext::blocks(harmonics) {
            for unknown in 0..n {
                let index = block * n + unknown;
                x[index] = if unknown < context.voltage_unknowns {
                    if block == 0 {
                        // Node order: in, out. DC near 0.35 / 0.55 V.
                        if unknown == 0 {
                            0.35
                        } else {
                            0.55 + 0.01 * (index as f64).sin()
                        }
                    } else {
                        0.02 * (1.7 * index as f64 + 0.3).sin()
                    }
                } else {
                    2.0e-4 * (0.9 * index as f64).cos()
                };
            }
        }
        let (worst_rel, worst_abs) = fd_worst(&circuit, &context, &x, harmonics);
        println!("hb diode jacobian fd: worst_rel = {worst_rel:e}, worst_abs = {worst_abs:e}");
        assert!(worst_rel < 1e-6, "worst relative diff {worst_rel:e}");
    }

    /// Bare Level-1 stage (common source, resistive drain load) for
    /// the Jacobian check, in either polarity. Node order is
    /// vdd, in, out.
    fn mosfet_circuit(pmos: bool) -> Circuit {
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, 1.8);
        circuit.voltage_waveform(
            "VIN",
            input,
            ground,
            Waveform::Sine {
                offset: if pmos { 0.8 } else { 1.0 },
                amplitude: 0.1,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        if pmos {
            let model = crate::MosfetModel {
                lambda: 0.02,
                ..crate::MosfetModel::pmos(0.4, 5.0e-4)
            };
            circuit.mosfet("M1", output, input, vdd, vdd, 10.0, 1.0, model);
        } else {
            let model = crate::MosfetModel {
                lambda: 0.02,
                ..crate::MosfetModel::nmos(0.4, 1.0e-3)
            };
            circuit.mosfet("M1", output, input, ground, ground, 10.0, 1.0, model);
        }
        circuit.resistor("RD", vdd, output, 10_000.0);
        if pmos {
            circuit.resistor("R1", output, ground, 1_000.0);
        }
        circuit
    }

    #[test]
    fn mosfet_jacobian_matches_finite_differences() {
        // Evaluation points sit in saturation for both polarities
        // (NMOS: Vgs 1.0, Vds 1.6; PMOS: Vsg 1.0, Vsd 0.9, overdrive
        // 0.6 in both), with 0.01-scale harmonic coefficients, so
        // no sample crosses a region boundary. This checks the
        // stamp_mosfet terminal pattern, including the PMOS
        // forward-frame mirror, as a true derivative.
        for pmos in [false, true] {
            let circuit = mosfet_circuit(pmos);
            let options = HbOptions {
                period: 1.0e-3,
                harmonics: 2,
                ..HbOptions::default()
            };
            let context = circuit.hb_context(&options).unwrap();
            let harmonics = 2;
            let n = context.unknowns;
            let dc_nodes = if pmos {
                [1.8, 0.8, 0.9]
            } else {
                [1.8, 1.0, 1.6]
            };
            let mut x = vec![0.0; HbContext::blocks(harmonics) * n];
            for block in 0..HbContext::blocks(harmonics) {
                for (unknown, slot) in x[block * n..(block + 1) * n].iter_mut().enumerate() {
                    // Global index in the harmonic-major coefficient
                    // vector, for the deterministic pattern below.
                    let index = block * n + unknown;
                    *slot = if unknown < context.voltage_unknowns {
                        if block == 0 {
                            dc_nodes.get(unknown).copied().unwrap_or(0.0)
                        } else {
                            0.01 * (1.7 * index as f64 + 0.3).sin()
                        }
                    } else {
                        2.0e-4 * (0.9 * index as f64).cos()
                    };
                }
            }
            let (worst_rel, worst_abs) = fd_worst(&circuit, &context, &x, harmonics);
            println!(
                "hb mosfet (pmos={pmos}) jacobian fd: worst_rel = {worst_rel:e}, worst_abs = {worst_abs:e}"
            );
            assert!(
                worst_rel < 1e-6,
                "pmos={pmos} worst relative diff {worst_rel:e}"
            );
        }
    }
}
