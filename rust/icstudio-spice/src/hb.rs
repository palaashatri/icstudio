//! Harmonic balance (HB) of a commensurate multi-tone driven circuit.
//!
//! [`Circuit::harmonic_balance`] finds the periodic steady state truncated
//! to `H` harmonics of a user period by solving the harmonic-domain
//! balance equations with a block Newton iteration. This is the textbook
//! harmonic-balance formulation from public numerical-methods literature
//! (clean-room: no proprietary formulation is used).
//!
//! ## Bounded scope (phases 0+1+2)
//!
//! Only commensurate multi-tone driven circuits are supported (every
//! undamped sine at an integer multiple of `1/period` up to `H`; see
//! the bounded commensurate scope below), with hand-rolled DFT/IDFT
//! conversion between `H` harmonics and `M = 3 * (2H + 1)` time
//! samples. Devices in
//! scope: linear R/C/L, independent sources, the Shockley diode,
//! Level-1 MOSFETs (conduction, plus terminal charges when the card
//! carries capacitances), and BSIM4-subset MOSFETs (conduction plus
//! the subset card's terminal charges).
//!
//! ## Bounded commensurate multi-tone scope
//!
//! Every undamped sine source frequency must be an integer multiple
//! `k_s * (1/period)` of the common fundamental, with
//! `1 <= k_s <= H` (relative tolerance `1e-9` on
//! `frequency * period` against the nearest integer, the same
//! machinery the former single-tone `1/period` check used), and its
//! coefficients land in harmonic block `k_s` with delay phase
//! `k_s * omega0 * delay`. So tones in an `a : b` ratio (for example
//! sines at `2*fc` and `3*fc` with `period = 1/fc`) are one periodic
//! steady state at the common period -- the same commensurate
//! support driven PSS already has, whose common period is an integer
//! multiple of each source period. The coverage boundary is exact:
//! a ratio `a : b` of tones whose own retained orders are `H1` and
//! `H2` needs `H >= a*H1 + b*H2` to represent their mixing products
//! (in general a mixing product of orders `a_i` needs
//! `H >= sum a_i * order_i`), and in every case `H <= 10` and
//! `(2H + 1) * n <= 900` cap the block. Incommensurate
//! (non-commensurate) sine frequencies are refused by name: a true
//! quasi-periodic steady state (QPSS) is deferred, blocked on a 2D
//! realification of the harmonic unknown vector, a torus
//! (two-period) solution contract for the traces, and a near-DC
//! lattice policy for sidebands arbitrarily close to DC.
//!
//! ## Formulation
//!
//! Unknowns are harmonic-major: `[DC, 1cos, 1sin, ..., Hcos, Hsin]`,
//! each block of length `n` (node voltages excluding ground, then
//! voltage-source/inductor branch currents, in [`Circuit::unknowns`]
//! order). A waveform is
//! `x(t) = X0 + sum_k (Xkc cos(k w0 t) + Xks sin(k w0 t))`.
//! The residual is `L_k X_k + DFT_k(I_nl(x(t_m))) + I^disp_k - B_k = 0`
//! per harmonic block, where `L_k` is the linear stamp at `k * w0`
//! (R: `G`, C: `j k w0 C`, L: branch with `j k w0 L`, source branch
//! constraints and the `GMIN` shunt on every harmonic), `I_nl` is the
//! per-sample nonlinear conduction current (diode / Level-1 / BSIM4
//! subset, evaluated by the existing pure evaluators at the circuit
//! temperature), `I^disp_k = j k w0 Qhat_k` is the displacement
//! harmonic (see below), and `B_k` are the analytic source harmonic
//! coefficients. In cos/sin coefficients `j k w0` acts as
//! `(Qkc, Qks) -> (k w0 Qks, -k w0 Qkc)` (and `0` at DC), the same
//! rotation the linear capacitor stamp uses. The Newton Jacobian is
//! `L + DFT * blockdiag(J_m) * IDFT` over the `M` samples for the
//! conduction part, plus, per harmonic row `k`, the charge block
//! `j k w0 * DFT * diag(dQ/dV at each sample) * IDFT` (the DC row is
//! zero); for the diode, `J_m` uses the evaluator's conductance, and
//! zero where the evaluator's exponential cap is active (there the
//! capped current's true derivative is zero, and the Jacobian must be
//! the derivative of the residual actually evaluated). Acceptance is
//! the weighted max residual ratio at most one (row term scales
//! `sum |J_ij x_j| + |rhs_i|` in the engine's Newton pattern), plus a
//! tail guard and an alias self-check (see
//! [`Circuit::harmonic_balance`]).
//!
//! ## Charge conversion (phase 2)
//!
//! Device charges are converted by sampling charge, never by sampling
//! `C(V) * vdot`: at every oversampled sample the terminal charges
//! `Q(V_m)` are evaluated by the pure model evaluators (Level-1 via
//! `MosfetModel::terminal_charges_at_temperature` at
//! `effective_temperature_k()`, with the same `forward_frame`
//! polarity permutation the transient charge stamp applies; BSIM4 via
//! the temperature-adjusted card's `terminal_charges`), the charge
//! samples are DFT'd to `Qhat_k`, and `j k w0 Qhat_k` is added to the
//! conduction harmonics. Q-sampling is the only honest conversion
//! here because the identities that make a displacement current
//! physical then hold algebraically, whatever the truncation:
//! the model charges satisfy `sum_k Q_k(V) == 0` identically at every
//! sample, so `sum_k Qhat_k == 0` for every `k` and therefore
//! `sum_k I^disp_k == 0` for every `k` automatically; and the DC
//! displacement harmonic is `j * 0 * w0 * Qhat_0 == 0` identically
//! (a periodic charge pumps no net DC). Sampling `C(V) * vdot`
//! instead would differentiate the truncated voltage waveform and
//! multiply by a bias-dependent matrix: the result would not be the
//! derivative of any single-valued terminal charge, and both
//! identities above would depend on the consistency/accuracy of the
//! sampled capacitance matrix rather than following from `sum Q == 0`.
//!
//! Jacobians of the charge blocks: Level-1 uses the capacitance
//! matrix `dQ/dV` returned in `MosfetCharges` (the models crate
//! evaluates that matrix by its documented central finite
//! differences of the charge functions); BSIM4-subset charge
//! derivatives in this module are central finite differences of the
//! card's charge evaluator over the terminal voltages, with step
//! `1e-6 * max(|V_terminal|, 0.1 V)` (the models crate's documented
//! derivative convention). Both are therefore finite-difference
//! (quasi-Newton) Jacobians for the charge part: the residual itself
//! always uses the exact sampled charges, so a converged solution is
//! unaffected by the Jacobian approximation — only the Newton path
//! (convergence rate/robustness) sees it.
//!
//! Two inherited model caveats apply. First, the BSIM4 subset's
//! intrinsic charge is strong-inversion only — zero below its
//! threshold even though its conduction is a smooth subthreshold
//! current there (`icstudio-models` `Bsim4Subset::terminal_charges`) —
//! so a swing crossing that threshold puts a kink in `Q(V(t))` whose
//! Fourier decay is only algebraic; the tail guard at `H <= 10` is
//! what catches that slow decay and refuses the run by name rather
//! than returning a silently truncated spectrum. Second,
//! charge-inclusive HB follows the transient charge model, so at high
//! frequency it will NOT match the engine's conductive-only AC
//! analysis for a capacitated device — that discrepancy is the
//! documented AC limitation (see `icstudio-models` Level-1 charge
//! documentation: a `jw * dQ/dV` AC stamp has a nonphysical
//! high-frequency asymptote for this charge partition), not an HB
//! error. HB-vs-PSS agreement (both solve the same charge-bearing
//! transient equations) is the meaningful cross-check.
//!
//! ## Named rejections
//!
//! Pulse/PWL/damped-sine sources, sine sources whose frequency is not
//! an integer multiple of `1/period` with `1 <= k_s <= H`
//! (incommensurate / non-commensurate frequencies and harmonics
//! above `H` are refused by name; see the bounded commensurate
//! scope above), AC-phasor-only drive, circuits with no periodic source
//! (autonomous circuits belong to PSS), and Verilog-A elements are
//! rejected by name before any solve.

use std::collections::BTreeMap;

use crate::{
    AccuracyMode, AccuracySettings, Bsim4Subset, Circuit, Complex, Element, GMIN, NoiseParameters,
    SimError, Waveform, bsim4_operating_point, diode_charge_at_temperature,
    diode_current_at_temperature, diode_true_conductance_at_temperature, forward_frame, invalid,
    linalg::{Matrix, solve_real},
    mosfet_operating_point_at_temperature, physical_charges, validate_diode_card,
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
    /// frequency `k_s / period` for an integer `1 <= k_s <= harmonics`
    /// (relative tolerance 1e-9 on `frequency * period`).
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
    pub(crate) fn samples(&self) -> usize {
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
pub(crate) struct HbContext {
    pub(crate) period: f64,
    pub(crate) omega0: f64,
    pub(crate) unknowns: usize,
    pub(crate) voltage_unknowns: usize,
    pub(crate) node_count: usize,
    pub(crate) temperature_k: f64,
    pub(crate) linear_g: Matrix<f64>,
    pub(crate) linear_susc: Matrix<f64>,
    pub(crate) source_rhs: Vec<f64>,
    pub(crate) has_nonlinear: bool,
    /// At least one device carries terminal charges (a capacitance-
    /// bearing Level-1 card or any BSIM4-subset device), so the
    /// charge-sampling conversion runs. Bare Level-1 cards evaluate
    /// to identically zero charges and skip it.
    pub(crate) has_charge: bool,
}

impl HbContext {
    /// Harmonic blocks `2H + 1` for a stage of `harmonics` harmonics.
    pub(crate) fn blocks(harmonics: usize) -> usize {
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
pub(crate) struct DftTables {
    pub(crate) samples: usize,
    pub(crate) cos: Vec<Vec<f64>>,
    pub(crate) sin: Vec<Vec<f64>>,
}

impl DftTables {
    pub(crate) fn new(samples: usize, harmonics: usize) -> Self {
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
    pub(crate) fn dft_coeff(&self, block: usize, m: usize) -> f64 {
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
    pub(crate) fn idft_coeff(&self, block: usize, m: usize) -> f64 {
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
pub(crate) fn idft_to_samples(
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
pub(crate) fn dft_from_samples(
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

/// Applies the displacement operator `j k w0` to harmonic-major
/// coefficients (flat `blocks * count`): block `k >= 1` rotates
/// `(cos, sin) -> k w0 * (sin, -cos)` and the DC block maps to zero.
/// This is the same rotation the linear susceptance stamp applies.
fn apply_displacement_operator(
    coefficients: &[f64],
    harmonics: usize,
    count: usize,
    omega0: f64,
) -> Vec<f64> {
    let mut result = vec![0.0; coefficients.len()];
    for k in 1..=harmonics {
        let factor = k as f64 * omega0;
        let cos_block = (2 * k - 1) * count;
        let sin_block = (2 * k) * count;
        for i in 0..count {
            result[cos_block + i] = factor * coefficients[sin_block + i];
            result[sin_block + i] = -factor * coefficients[cos_block + i];
        }
    }
    result
}

/// Displacement harmonics `j k w0 Qhat_k` of one device's terminal
/// charge samples: `charge_samples[m]` is `[Qd, Qg, Qs, Qb]` (physical
/// frame) at sample `m` of `tables`, and the result is one
/// `[d, g, s, b]` entry per harmonic block in harmonic-major order
/// (`DC, 1cos, 1sin, ...`).
///
/// Because the model charges satisfy `sum Q == 0` at every sample,
/// the returned DC block is exactly zero and the four terminal
/// entries sum to zero in every block (see the module docs); both
/// identities are exercised directly by the unit tests.
#[allow(dead_code)]
pub(crate) fn hb_displacement_harmonics(
    charge_samples: &[[f64; 4]],
    harmonics: usize,
    omega0: f64,
    tables: &DftTables,
) -> Vec<[f64; 4]> {
    assert_eq!(
        charge_samples.len(),
        tables.samples,
        "charge sample count must match the DFT table"
    );
    let mut flat = vec![0.0; tables.samples * 4];
    for (m, charges) in charge_samples.iter().enumerate() {
        flat[m * 4..(m + 1) * 4].copy_from_slice(charges);
    }
    let charge_harmonics = dft_from_samples(&flat, harmonics, 4, tables);
    let displacement = apply_displacement_operator(&charge_harmonics, harmonics, 4, omega0);
    let blocks = HbContext::blocks(harmonics);
    (0..blocks)
        .map(|block| {
            let base = block * 4;
            [
                displacement[base],
                displacement[base + 1],
                displacement[base + 2],
                displacement[base + 3],
            ]
        })
        .collect()
}

/// Physical-frame terminal charges `[Qd, Qg, Qs, Qb]` of a BSIM4-subset
/// card at terminal voltages `[Vd, Vg, Vs, Vb]` (n-channel frame, the
/// card's own reverse mode inside `terminal_charges`).
fn bsim_terminal_charges(card: &Bsim4Subset, voltages: [f64; 4]) -> [f64; 4] {
    let charges = card.terminal_charges(
        voltages[1] - voltages[2],
        voltages[0] - voltages[2],
        voltages[3] - voltages[2],
    );
    [charges.qd, charges.qg, charges.qs, charges.qb]
}

/// `dQ/dV` of a BSIM4-subset card by central finite differences of its
/// charge evaluator over the terminal voltages `[Vd, Vg, Vs, Vb]`,
/// step `1e-6 * max(|V_terminal|, 0.1)` per column (the models
/// crate's documented derivative convention). This is a
/// finite-difference (quasi-Newton) Jacobian for the charge block;
/// the residual always uses the exact sampled charges. Returns the
/// matrix in `[row terminal][column terminal]` order.
fn bsim_charge_capacitance_fd(card: &Bsim4Subset, voltages: [f64; 4]) -> [[f64; 4]; 4] {
    let mut capacitance = [[0.0; 4]; 4];
    for column in 0..4 {
        let step = 1.0e-6 * voltages[column].abs().max(0.1);
        let mut raised = voltages;
        raised[column] += step;
        let mut lowered = voltages;
        lowered[column] -= step;
        let plus = bsim_terminal_charges(card, raised);
        let minus = bsim_terminal_charges(card, lowered);
        for row in 0..4 {
            capacitance[row][column] = (plus[row] - minus[row]) / (2.0 * step);
        }
    }
    capacitance
}

/// One harmonic-balance residual evaluation: the residual vector, its
/// Jacobian (`L + DFT * blockdiag(J_m) * IDFT` for conduction, plus
/// the `j k w0`-rotated charge blocks), and the linearised
/// right-hand side that the engine's Newton row scales are computed
/// against (`B - (F_nl - J_nl X)`, so that `J X - rhs_equiv` is the
/// residual).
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

/// Stamps one device's sampled terminal charges into the per-sample
/// charge vectors and capacitance matrix at sample `m`: node row
/// `terminals[t]` receives `Q_t` and `Q_t - sum_l C[t][l] V_l`
/// (ground rows are dropped, as every node row in the unknown vector
/// is), and `cm` accumulates `C[t][l]` on `(terminals[t], terminals[l])`.
#[allow(clippy::too_many_arguments)]
fn stamp_charge_samples(
    charge_samples: &mut [f64],
    charge_minus_cx: &mut [f64],
    cm: &mut Matrix<f64>,
    m: usize,
    n: usize,
    node_count: usize,
    terminals: [usize; 4],
    voltages: [f64; 4],
    charges: [f64; 4],
    capacitance: [[f64; 4]; 4],
) {
    for row in 0..4 {
        let row_node = terminals[row];
        if row_node == 0 || row_node >= node_count {
            continue;
        }
        let row_index = row_node - 1;
        let cx: f64 = (0..4)
            .map(|column| capacitance[row][column] * voltages[column])
            .sum();
        charge_samples[m * n + row_index] += charges[row];
        charge_minus_cx[m * n + row_index] += charges[row] - cx;
        for column in 0..4 {
            let column_node = terminals[column];
            if column_node > 0 && column_node < node_count {
                cm.add(row_index, column_node - 1, capacitance[row][column]);
            }
        }
    }
}

/// Stamps one MOSFET's conduction current and terminal derivatives
/// (`point` in the `stamp_mosfet` pattern) into the per-sample
/// current vector and Jacobian.
fn stamp_mosfet_conduction(
    current: &mut [f64],
    jm: &mut Matrix<f64>,
    node_count: usize,
    terminals: [usize; 4],
    point_current: f64,
    derivatives: [f64; 4],
) {
    for (row_node, sign, value) in [
        (terminals[0], 1.0, point_current),
        (terminals[2], -1.0, -point_current),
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

/// Per-sample nonlinear device terms at one time sample: conduction
/// currents, the conduction Jacobian `J_m`, the charge capacitance
/// matrix `C_m = dQ/dV` over the unknowns, and the stamped terminal
/// charges `Q_m` together with their linearised companion
/// `Q_m - C_m x_m` (node-row vectors). `xm` is the sample's full
/// unknown vector; only its node-voltage prefix is read, exactly as
/// the per-sample loop in [`hb_evaluate`] read it. The diode
/// exponential-cap zero-Jacobian rule and both charge stamps are
/// carried verbatim from that loop. Diode cards are validated once
/// at context construction (`hb_context_inner`, the only builder of
/// the `context` every caller passes), so this seam evaluates
/// without re-validating per sample.
pub(crate) type SampleDeviceTerms = (Vec<f64>, Matrix<f64>, Matrix<f64>, Vec<f64>, Vec<f64>);

pub(crate) fn sample_device_terms(
    circuit: &Circuit,
    context: &HbContext,
    xm: &[f64],
) -> SampleDeviceTerms {
    let n = context.unknowns;
    let node_count = context.node_count;
    let mut jm: Matrix<f64> = Matrix::zeros(n);
    let mut cm: Matrix<f64> = Matrix::zeros(n);
    let mut current = vec![0.0; n];
    let mut charge_samples = vec![0.0; n];
    let mut charge_minus_cx = vec![0.0; n];
    for element in circuit.elements() {
        match element {
            Element::Diode {
                anode,
                cathode,
                model,
                ..
            } => {
                let va = sample_node_voltage(xm, node_count, *anode);
                let vc = sample_node_voltage(xm, node_count, *cathode);
                let v = va - vc;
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
                // elsewhere. With RS/breakdown the cap test and
                // the derivative are at the internal junction
                // voltage and through the RS factor
                // (`diode_true_conductance_at_temperature`); the
                // legacy branch below is verbatim for cards
                // without those fields.
                let jac_conductance = if model.rs == 0.0 && !model.has_breakdown() {
                    let saturation = model.saturation_current_at_temperature(context.temperature_k);
                    let vt = model.emission * model.thermal_voltage;
                    if saturation > 0.0 && vt > 0.0 {
                        let vcrit = vt * (vt / (2.0_f64.sqrt() * saturation)).ln();
                        if v > vcrit || v < -100.0 * vt {
                            0.0
                        } else {
                            conductance
                        }
                    } else {
                        conductance
                    }
                } else {
                    diode_true_conductance_at_temperature(v, model, context.temperature_k)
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
                // Terminal charges (only a card carrying junction/
                // diffusion charge has any), mirroring the Level-1
                // charge sampling: anode `+Q`, cathode `-Q`, with the
                // 2x2 terminal capacitance block `[[C, -C], [-C, C]]`
                // (`C = dQ/dVd` through the RS implicit solve) in the
                // 4-terminal stamp helper's unused slots.
                if context.has_charge && model.has_charges() {
                    let (charge, capacitance) =
                        diode_charge_at_temperature(v, model, context.temperature_k);
                    stamp_charge_samples(
                        &mut charge_samples,
                        &mut charge_minus_cx,
                        &mut cm,
                        0,
                        n,
                        node_count,
                        [*anode, *cathode, 0, 0],
                        [va, vc, 0.0, 0.0],
                        [charge, -charge, 0.0, 0.0],
                        [
                            [capacitance, -capacitance, 0.0, 0.0],
                            [-capacitance, capacitance, 0.0, 0.0],
                            [0.0; 4],
                            [0.0; 4],
                        ],
                    );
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
                // Level-1 conduction: the drain current and
                // its terminal derivatives come from the
                // existing pure evaluator, whose
                // polarity/reverse swap is the forward-frame
                // mirror the DC/transient stamps use. Gate and
                // bulk conduction currents are exactly zero.
                let vd = sample_node_voltage(xm, node_count, *drain);
                let vg = sample_node_voltage(xm, node_count, *gate);
                let vs = sample_node_voltage(xm, node_count, *source);
                let vb = sample_node_voltage(xm, node_count, *bulk);
                let terminals = [*drain, *gate, *source, *bulk];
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
                stamp_mosfet_conduction(
                    &mut current,
                    &mut jm,
                    node_count,
                    terminals,
                    point.current,
                    derivatives,
                );
                // Terminal charges (only a card carrying
                // capacitances has any): the same
                // `forward_frame` polarity permutation and
                // `physical_charges` mirror as
                // `stamp_level1_charges`, evaluated at the
                // circuit temperature. The capacitance matrix
                // is taken from `MosfetCharges` unchanged —
                // mirroring both charges and voltages by the
                // polarity sign cancels (sign squared), as
                // documented at that stamp.
                if context.has_charge && model.has_capacitances() {
                    let (sign, vgs, vds, vbs) = forward_frame(model.kind, (vd, vg, vs, vb));
                    let charges = model.terminal_charges_at_temperature(
                        vgs,
                        vds,
                        vbs,
                        *width,
                        *length,
                        context.temperature_k,
                    );
                    stamp_charge_samples(
                        &mut charge_samples,
                        &mut charge_minus_cx,
                        &mut cm,
                        0,
                        n,
                        node_count,
                        terminals,
                        [vd, vg, vs, vb],
                        physical_charges(&charges, sign),
                        charges.capacitance,
                    );
                }
            }
            Element::Bsim4Mosfet {
                drain,
                gate,
                source,
                bulk,
                card,
                ..
            } => {
                // BSIM4-subset conduction: the card is
                // n-channel only and handles reverse mode
                // internally, so its derivatives stamp
                // directly in the `stamp_mosfet` pattern (as
                // in the DC/transient stamps), at the
                // temperature-adjusted card. Charges use the
                // same card (there is no separate temperature
                // variant of `terminal_charges`).
                let vd = sample_node_voltage(xm, node_count, *drain);
                let vg = sample_node_voltage(xm, node_count, *gate);
                let vs = sample_node_voltage(xm, node_count, *source);
                let vb = sample_node_voltage(xm, node_count, *bulk);
                let terminals = [*drain, *gate, *source, *bulk];
                let card = circuit.bsim4_card_at_temperature(card);
                let point = bsim4_operating_point(vd, vg, vs, vb, &card);
                let derivatives = [
                    point.gds,
                    point.gm,
                    -(point.gm + point.gds + point.gmb),
                    point.gmb,
                ];
                stamp_mosfet_conduction(
                    &mut current,
                    &mut jm,
                    node_count,
                    terminals,
                    point.current,
                    derivatives,
                );
                if context.has_charge {
                    let voltages = [vd, vg, vs, vb];
                    // Sign `+1` physical frame, exactly as
                    // `stamp_bsim4_charges`.
                    let charges = bsim_terminal_charges(&card, voltages);
                    let capacitance = bsim_charge_capacitance_fd(&card, voltages);
                    stamp_charge_samples(
                        &mut charge_samples,
                        &mut charge_minus_cx,
                        &mut cm,
                        0,
                        n,
                        node_count,
                        terminals,
                        voltages,
                        charges,
                        capacitance,
                    );
                }
            }
            _ => {}
        }
    }
    (current, jm, cm, charge_samples, charge_minus_cx)
}

/// One independent noise current source in parallel with a
/// device at one time sample (the periodic-noise intensity seam):
/// a current injected from node `from` to node `to` (ground is
/// `0`; the [`crate::noise`] stamp convention -- `from` receives
/// `+1`, `to` receives `-1` on the right-hand side), with
/// instantaneous one-sided white intensity `white_t` in A^2/Hz at
/// that sample and flicker modulation intensity `flicker_t` in A^2
/// at that sample (the numerator `s(t) = KF |Id(t)|^AF / (Cox L^2)`
/// of the POST convention in [`crate::pnoise`]; identically `0.0`
/// for resistors and diodes, and for every element when `KF == 0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct NoiseIntensity {
    pub(crate) from: usize,
    pub(crate) to: usize,
    pub(crate) white_t: f64,
    pub(crate) flicker_t: f64,
}

/// Per-sample white-noise intensities at one time sample `xm`
/// (a full unknown vector; only its node-voltage prefix is read,
/// exactly as [`sample_device_terms`] reads it). This is the
/// parallel intensity seam next to [`sample_device_terms`]: it
/// returns one [`NoiseIntensity`] per included element, in circuit
/// element order (resistors, Level-1 MOSFETs, BSIM4-subset
/// MOSFETs, Shockley diodes), so position `i` of the returned vector
/// names the same element at every sample of a trajectory.
///
/// Intensities (white, one-sided A^2/Hz, plus the MOSFET flicker
/// modulation numerator described below):
///
/// - resistor: `4 k T / R`, constant along the trajectory;
/// - Level-1 MOSFET: `4 k T gamma gm(t)`, from drain to source,
///   with `gm(t)` from [`mosfet_operating_point_at_temperature`]
///   at the sample terminal voltages and at the context
///   temperature -- the same at-temperature evaluator (and
///   temperature) as the conduction Jacobian in
///   [`sample_device_terms`]. (The OP [`crate::noise`] path
///   instead evaluates `gm` at nominal temperature; that
///   nominal-T inconsistency is documented in the periodic-noise
///   spike report and avoided here by using the at-temperature
///   path. At the nominal temperature the two agree.)
/// - BSIM4-subset MOSFET: `4 k T gamma gm(t)`, from drain to
///   source, with `gm(t)` from [`bsim4_operating_point`] on the
///   temperature-adjusted card
///   ([`Circuit::bsim4_card_at_temperature`]), exactly as
///   [`sample_device_terms`] evaluates it; the card oxide
///   capacitance is not needed for thermal noise (`gamma` is the
///   global [`NoiseParameters::gamma`]).
/// - Shockley diode: `2 q |Id(t)| + 4 k T gd(t)`, from anode to
///   cathode, with `(Id(t), gd(t))` from
///   [`diode_current_at_temperature`] at the sample diode voltage
///   and the context temperature -- the same evaluator and
///   temperature as the conduction stamp in
///   [`sample_device_terms`], and the same shared
///   [`crate::noise::diode_noise_psd`] formula (including its
///   returned-conductance choice) as the OP noise diode arm. No
///   flicker term exists for the diode (none is modeled anywhere).
///
/// Alongside the white intensity each MOSFET also carries its
/// flicker modulation intensity `flicker_t = KF |Id(t)|^AF /
/// (Cox L^2)` (A^2), from the same retained per-sample operating
/// point (`point.current`, so no extra device evaluation): for a
/// Level-1 MOSFET `Cox` is the global
/// [`NoiseParameters::oxide_capacitance`] and `L` the element
/// length (the OP-noise precedent, [`crate::noise`]); for a
/// BSIM4-subset MOSFET `Cox`/`L` are the temperature-adjusted
/// card's (`oxide_capacitance()`/`length`). A card's per-device
/// `flicker_kf`/`flicker_af` `Some` fields substitute into the
/// global pair independently via
/// [`crate::noise::effective_noise_parameters`] (the same funnel
/// as OP noise; `None`/`None` is a value-identical copy, so the
/// legacy densities are bit-identical). Resistors and diodes
/// carry `flicker_t = 0.0` (no flicker is modeled for them
/// anywhere), and an effective `KF == 0` makes that device's
/// `flicker_t` exactly `0.0` via [`crate::noise::flicker_density`].
///
/// `T` is the HB context temperature
/// ([`HbContext::temperature_k`], the circuit effective
/// temperature) for every `4 k T` prefactor, and `gamma` is
/// [`NoiseParameters::gamma`]. `NoiseParameters::temperature_k`
/// is not consulted by this seam (it is validated by the caller;
/// the flicker numerator carries no `T` prefactor). Diode cards
/// are validated once at context construction (`hb_context_inner`),
/// as in [`sample_device_terms`].
/// Capacitors, inductors, independent sources, and
/// Verilog-A instances contribute no intensity here (they are
/// noiseless in the [`crate::noise`] model as well). The signed
/// `gm` is used exactly as [`crate::noise`] uses it (no absolute
/// value), so the inherited reverse-mode sign behaviour of the
/// device evaluators is preserved.
pub(crate) fn sample_noise_intensities(
    circuit: &Circuit,
    context: &HbContext,
    xm: &[f64],
    noise: &NoiseParameters,
) -> Vec<NoiseIntensity> {
    let node_count = context.node_count;
    let four_kt = 4.0 * icstudio_models::BOLTZMANN_CONSTANT * context.temperature_k;
    let mut intensities = Vec::new();
    for element in circuit.elements() {
        match element {
            Element::Resistor {
                a, b, resistance, ..
            } => intensities.push(NoiseIntensity {
                from: *a,
                to: *b,
                white_t: four_kt / resistance,
                flicker_t: 0.0,
            }),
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
                let effective = crate::noise::effective_noise_parameters(
                    noise,
                    model.flicker_kf,
                    model.flicker_af,
                );
                intensities.push(NoiseIntensity {
                    from: *drain,
                    to: *source,
                    white_t: four_kt * noise.gamma * point.gm,
                    flicker_t: crate::noise::flicker_density(
                        &effective,
                        point.current,
                        effective.oxide_capacitance,
                        *length,
                    ),
                });
            }
            Element::Bsim4Mosfet {
                drain,
                gate,
                source,
                bulk,
                card,
                ..
            } => {
                let vd = sample_node_voltage(xm, node_count, *drain);
                let vg = sample_node_voltage(xm, node_count, *gate);
                let vs = sample_node_voltage(xm, node_count, *source);
                let vb = sample_node_voltage(xm, node_count, *bulk);
                let card = circuit.bsim4_card_at_temperature(card);
                let point = bsim4_operating_point(vd, vg, vs, vb, &card);
                let effective = crate::noise::effective_noise_parameters(
                    noise,
                    card.flicker_kf,
                    card.flicker_af,
                );
                intensities.push(NoiseIntensity {
                    from: *drain,
                    to: *source,
                    white_t: four_kt * noise.gamma * point.gm,
                    flicker_t: crate::noise::flicker_density(
                        &effective,
                        point.current,
                        card.oxide_capacitance(),
                        card.length,
                    ),
                });
            }
            Element::Diode {
                anode,
                cathode,
                model,
                ..
            } => {
                let vd = sample_node_voltage(xm, node_count, *anode)
                    - sample_node_voltage(xm, node_count, *cathode);
                let (current, conductance) =
                    diode_current_at_temperature(vd, model, context.temperature_k);
                intensities.push(NoiseIntensity {
                    from: *anode,
                    to: *cathode,
                    white_t: crate::noise::diode_noise_psd(
                        current,
                        conductance,
                        context.temperature_k,
                    ),
                    flicker_t: 0.0,
                });
            }
            _ => {}
        }
    }
    intensities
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
    let rhs = context.rhs_prefix(harmonics);

    // Time samples and per-sample nonlinear currents/Jacobians.
    let samples = idft_to_samples(x, harmonics, n, tables);
    let mut nonlinear_samples = vec![0.0; tables.samples * n];
    let mut nonlinear_minus_jx = vec![0.0; tables.samples * n];
    let mut sample_jacobians: Vec<Matrix<f64>> = Vec::new();
    // Charge samples (physical node rows) and their linearised
    // companion `Q_m - C_m x_m`, plus the per-sample capacitance
    // matrices `C_m = dQ/dV` over the unknowns. Allocated only when a
    // charge-bearing device is present.
    let mut charge_samples = vec![0.0; tables.samples * n];
    let mut charge_minus_cx = vec![0.0; tables.samples * n];
    let mut sample_charge_jacobians: Vec<Matrix<f64>> = Vec::new();
    if context.has_nonlinear {
        sample_jacobians.reserve(tables.samples);
        if context.has_charge {
            sample_charge_jacobians.reserve(tables.samples);
        }
        for m in 0..tables.samples {
            let xm = &samples[m * n..(m + 1) * n];
            let (current, jm, cm, charge_m, charge_minus_cx_m) =
                sample_device_terms(circuit, context, xm);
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
            if context.has_charge {
                charge_samples[m * n..(m + 1) * n].copy_from_slice(&charge_m);
                charge_minus_cx[m * n..(m + 1) * n].copy_from_slice(&charge_minus_cx_m);
                sample_charge_jacobians.push(cm);
            }
        }
    }

    let nonlinear_harmonics = dft_from_samples(&nonlinear_samples, harmonics, n, tables);
    let mut diff_harmonics = dft_from_samples(&nonlinear_minus_jx, harmonics, n, tables);

    // Displacement conversion: DFT the sampled charges, apply
    // `j k w0` per harmonic row, and fold the charge companion
    // `Q_m - C_m x_m` through the same operator so `rhs_equiv`
    // matches the full (conduction + charge) Jacobian assembled
    // below. Both vectors are identically zero when no
    // charge-bearing device is present. Note the DC block of the
    // operator is zero, so DC displacement is exactly zero.
    let displacement_harmonics = if context.has_charge {
        let charge_harmonics = dft_from_samples(&charge_samples, harmonics, n, tables);
        let displacement =
            apply_displacement_operator(&charge_harmonics, harmonics, n, context.omega0);
        let charge_diff_harmonics = dft_from_samples(&charge_minus_cx, harmonics, n, tables);
        let charge_diff =
            apply_displacement_operator(&charge_diff_harmonics, harmonics, n, context.omega0);
        for (entry, extra) in diff_harmonics.iter_mut().zip(charge_diff.iter()) {
            *entry += extra;
        }
        displacement
    } else {
        vec![0.0; size]
    };

    // Residual: linear blocks plus nonlinear DFT and displacement
    // harmonics minus source RHS.
    let mut residual = vec![0.0; size];
    for index in 0..size {
        residual[index] = nonlinear_harmonics[index] + displacement_harmonics[index] - rhs[index];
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

    // Charge Jacobian blocks: per harmonic row `k`, `j k w0` times
    // `DFT * diag(C_m) * IDFT`. In cos/sin rows `j k w0` rotates the
    // DFT row: the cos row takes `+k w0` times the sin DFT row and
    // the sin row takes `-k w0` times the cos DFT row; the DC row is
    // zero. Level-1 `C_m` is the `MosfetCharges` capacitance matrix;
    // BSIM4 `C_m` is the central-FD matrix over terminal voltages
    // (quasi-Newton — see the module docs).
    if context.has_charge {
        for (m, cm) in sample_charge_jacobians.iter().enumerate() {
            for k in 1..=harmonics {
                let factor = k as f64 * context.omega0;
                let cos_block = 2 * k - 1;
                let sin_block = 2 * k;
                let cos_scale = factor * tables.dft_coeff(sin_block, m);
                let sin_scale = -factor * tables.dft_coeff(cos_block, m);
                for column_block in 0..blocks {
                    let idft = tables.idft_coeff(column_block, m);
                    if idft == 0.0 {
                        continue;
                    }
                    for i in 0..n {
                        for j in 0..n {
                            let value = cm.get(i, j);
                            if value == 0.0 {
                                continue;
                            }
                            jacobian.add(
                                cos_block * n + i,
                                column_block * n + j,
                                cos_scale * idft * value,
                            );
                            jacobian.add(
                                sin_block * n + i,
                                column_block * n + j,
                                sin_scale * idft * value,
                            );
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
        // A non-finite denominator (scale overflow) fails the gate: a
        // finite magnitude over an infinite denominator would read 0.
        let ratio = if !magnitude.is_finite() || !denominator.is_finite() {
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
        // A non-finite denominator (scale overflow) fails the gate: a
        // finite tail over an infinite denominator would read 0.
        let ratio = if !tail.is_finite() || !denominator.is_finite() {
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

/// `(coefficients, harmonic block k_s, is_periodic)` returned by
/// [`hb_source_coefficients`].
type HbSourceCoefficients = ((f64, f64, f64), usize, bool);

/// Analytic harmonic coefficients `(DC, cos_{k_s}, sin_{k_s})` of one
/// independent source, with the named HB rejections for its waveform
/// kind. Returns the harmonic block `k_s` the sine coefficients land
/// in (`0` for a DC-only source, which has no harmonic block) and
/// whether the source is a periodic (sine) source.
fn hb_source_coefficients(
    name: &str,
    dc: f64,
    ac: Complex,
    waveform: &Option<Waveform>,
    period: f64,
    omega0: f64,
    harmonics: usize,
) -> Result<HbSourceCoefficients, SimError> {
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
            Ok(((dc, 0.0, 0.0), 0, false))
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
            // Commensurate multi-tone: `frequency * period` must be
            // an integer `k_s` (relative tolerance 1e-9, the same
            // machinery as the former `frequency == 1/period` check
            // generalized to `frequency == k_s / period`), with
            // `1 <= k_s <= harmonics`.
            let ratio = frequency * period;
            let rounded = ratio.round();
            let noncommensurate = |ratio: f64| {
                invalid(format!(
                    "HB sine source '{name}' frequency {frequency:e} Hz is not \
                     commensurate with the HB fundamental 1/period ({expected:e} \
                     Hz for period {period:e} s): frequency * period = {ratio:e} \
                     is not an integer within relative tolerance 1e-9; \
                     multi-tone incommensurate / non-commensurate frequencies \
                     are not supported (QPSS deferred -- a quasi-periodic \
                     steady state needs two incommensurate fundamentals; \
                     choose a common fundamental period such that every sine \
                     is an integer multiple of 1/period)"
                ))
            };
            if !ratio.is_finite() || !rounded.is_finite() || rounded < 1.0 {
                return Err(noncommensurate(ratio));
            }
            let target = rounded * expected;
            if (frequency - target).abs() > 1e-9 * target.abs().max(frequency.abs()) {
                return Err(noncommensurate(ratio));
            }
            if rounded > harmonics as f64 {
                let k_s = rounded as usize;
                return Err(invalid(format!(
                    "HB sine source '{name}' frequency {frequency:e} Hz is \
                     harmonic {k_s} of the HB fundamental 1/period ({expected:e} \
                     Hz for period {period:e} s) but harmonics H = {harmonics} \
                     < {k_s}; increase harmonics to at least {k_s} (mixing \
                     products of commensurate tones need \
                     H >= sum a_i*order_i, and H is capped at 10); choose a \
                     common fundamental period such that every sine is an \
                     integer multiple of 1/period within H -- multi-tone \
                     incommensurate / non-commensurate frequencies are not \
                     supported (QPSS deferred -- a quasi-periodic steady \
                     state needs two incommensurate fundamentals)"
                )));
            }
            let k_s = rounded as usize;
            let phase = k_s as f64 * omega0 * delay;
            Ok((
                (*offset, -amplitude * phase.sin(), amplitude * phase.cos()),
                k_s,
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
    pub(crate) fn hb_context(&self, options: &HbOptions) -> Result<HbContext, SimError> {
        self.hb_context_inner(options, false)
    }

    /// Builds the HB context for a PAC run linearizing about a PSS
    /// (shooting) trajectory instead of the HB trajectory: the linear
    /// stamps (`linear_g`/`linear_susc`, GMIN, charge/nonlinear flags)
    /// are identical to [`Circuit::hb_context`], but the source
    /// handling differs because the PSS integrator, not the HB source
    /// harmonics, drives the trajectory. Sine-only HB source rules
    /// (undamped sine at an integer multiple of `1/period`, no
    /// pulse/PWL/AC-phasor-only) are
    /// NOT applied here; periodic pulse/sine sources are left to the
    /// PSS period detection, which rejects non-periodic/PWL/Verilog-A
    /// by name. `source_rhs` stays zero and is unused in this mode
    /// (PAC consumes only the linear stamps and the per-sample device
    /// terms from the context). The HB path above is byte-identical:
    /// with `pss_trajectory == false` every branch executes exactly as
    /// before.
    pub(crate) fn hb_context_for_pss_trajectory(
        &self,
        options: &HbOptions,
    ) -> Result<HbContext, SimError> {
        self.hb_context_inner(options, true)
    }

    fn hb_context_inner(
        &self,
        options: &HbOptions,
        pss_trajectory: bool,
    ) -> Result<HbContext, SimError> {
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
        let mut has_charge = false;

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
                    let ((dc_coeff, cos_k, sin_k), k_s, periodic) = if pss_trajectory {
                        // PSS drives the trajectory; the HB source
                        // harmonics are unused (left zero). Any
                        // waveform counts toward the periodic-source
                        // tally here — PSS period detection applies
                        // the real rules (undamped sine / periodic
                        // pulse fundamentals) by name.
                        ((0.0, 0.0, 0.0), 0, waveform.is_some())
                    } else {
                        hb_source_coefficients(
                            name,
                            *dc,
                            *ac,
                            waveform,
                            options.period,
                            omega0,
                            options.harmonics,
                        )?
                    };
                    periodic_sources += periodic as usize;
                    let row = voltage_unknowns + branch;
                    stamp_branch_coupling(&mut linear_g, node_count, *positive, *negative, row);
                    source_rhs[row] += dc_coeff;
                    if k_s >= 1 {
                        source_rhs[(2 * k_s - 1) * unknowns + row] += cos_k;
                        source_rhs[(2 * k_s) * unknowns + row] += sin_k;
                    }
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
                    let ((dc_coeff, cos_k, sin_k), k_s, periodic) = if pss_trajectory {
                        ((0.0, 0.0, 0.0), 0, waveform.is_some())
                    } else {
                        hb_source_coefficients(
                            name,
                            *dc,
                            *ac,
                            waveform,
                            options.period,
                            omega0,
                            options.harmonics,
                        )?
                    };
                    periodic_sources += periodic as usize;
                    for (node, sign) in [(*positive, 1.0), (*negative, -1.0)] {
                        if node == 0 || node >= node_count {
                            continue;
                        }
                        let index = node - 1;
                        source_rhs[index] += sign * dc_coeff;
                        if k_s >= 1 {
                            source_rhs[(2 * k_s - 1) * unknowns + index] += sign * cos_k;
                            source_rhs[(2 * k_s) * unknowns + index] += sign * sin_k;
                        }
                    }
                }
                Element::Diode { name, model, .. } => {
                    // Solve-entry card guard, hoisted once per diode
                    // element at context construction: this is the
                    // single choke point every per-sample consumer
                    // (`sample_device_terms` for HB/PAC conversion and
                    // `sample_noise_intensities` for PNoise) passes
                    // through before its first
                    // `diode_current_at_temperature` call (all of them
                    // take the `HbContext` built here), so validating
                    // here keeps no sampling seam able to evaluate an
                    // unchecked card -- the evaluator's exponential
                    // clamp would panic on the NaN critical voltage a
                    // non-positive emission/saturation current
                    // produces -- while the per-sample loops (samples
                    // x Newton iterations) pay no repeated validation.
                    // Mirrors the operating-point/AC stamp guard in
                    // `lib.rs` (`validate_diode_card`).
                    validate_diode_card(name, model)?;
                    has_nonlinear = true;
                    // A charge-bearing diode card enters through the
                    // charge-sampling conversion in
                    // `sample_device_terms`, exactly like a
                    // capacitance-bearing Level-1 card; a charge-free
                    // card's charges are identically zero.
                    has_charge |= model.has_charges();
                }
                Element::Mosfet { model, .. } => {
                    has_nonlinear = true;
                    // A capacitance-bearing card enters through the
                    // charge-sampling conversion (module docs); a
                    // bare card's charges are identically zero.
                    has_charge |= model.has_capacitances();
                }
                Element::Bsim4Mosfet { .. } => {
                    has_nonlinear = true;
                    has_charge = true;
                }
                Element::VerilogA { name, .. } => {
                    if !pss_trajectory {
                        return Err(invalid(format!(
                            "HB does not support Verilog-A element '{name}': a \
                             Verilog-A instance is not a conduction-only device of \
                             this HB phase (its committed dynamic state is not \
                             part of the harmonic unknown vector)"
                        )));
                    }
                    // PSS trajectory mode: the PSS period detection
                    // rejects Verilog-A by name before the trajectory
                    // is used, so the context stamp is a no-op here.
                }
            }
        }
        if periodic_sources == 0 && !pss_trajectory {
            return Err(invalid(
                "no periodic source: autonomous circuits are not supported by \
                 HB; use autonomous PSS (Circuit::periodic_steady_state_autonomous) \
                 for free-running oscillators",
            ));
        }
        // In PSS-trajectory mode a circuit with no periodic source is
        // rejected by name by the PSS run that follows (driven PSS
        // requires a periodic source), before any sample is used.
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
            has_charge,
        })
    }

    /// Harmonic balance of a commensurately driven circuit (every
    /// sine at an integer multiple of `1/period`; see the module
    /// documentation).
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

    /// Capacitance-bearing Level-1 stage for the charge Jacobian
    /// check, in either polarity, metres throughout (the
    /// `tests/capacitance.rs` pattern). `kp` is scaled down with the
    /// wide geometry so `beta = kp * W/L` stays at the usual
    /// demo-card bias current while `Cox * W * L` is large enough
    /// that the displacement Jacobian is comparable to conduction
    /// at the 10 MHz test period (at 1 kHz with micron widths the
    /// charge entries would be ~1e-9 S and a wrong charge Jacobian
    /// would hide under the `1 + |fd|` scale of `fd_worst`).
    /// Node order is vdd, in, out.
    fn charge_mosfet_circuit(pmos: bool) -> Circuit {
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
                frequency: 1.0e7,
                delay: 0.0,
                damping: 0.0,
            },
        );
        if pmos {
            let model = crate::MosfetModel {
                lambda: 0.02,
                ..crate::MosfetModel::pmos(0.4, 1.0e-6)
            }
            .with_demo_capacitances();
            circuit.mosfet("M1", output, input, vdd, vdd, 1.0e-3, 1.0e-6, model);
        } else {
            let model = crate::MosfetModel {
                lambda: 0.02,
                ..crate::MosfetModel::nmos(0.4, 2.0e-6)
            }
            .with_demo_capacitances();
            circuit.mosfet("M1", output, input, ground, ground, 1.0e-3, 1.0e-6, model);
        }
        circuit.resistor("RD", vdd, output, 10_000.0);
        if pmos {
            circuit.resistor("R1", output, ground, 1_000.0);
        }
        circuit
    }

    /// BSIM4-subset stage for the charge Jacobian check. The demo
    /// card's width is scaled x500 (2 um -> 1 mm) and `u0` divided by
    /// the same factor, which keeps `beta ~ mu * Cox * W/L` (and
    /// hence the bias current) at the demo value while `Cox * W * L`
    /// — and therefore every charge Jacobian entry at the 10 MHz
    /// test period — scales x500 into visibility for `fd_worst`.
    /// Node order is vdd, in, out.
    fn charge_bsim_circuit() -> Circuit {
        let card = match icstudio_models::DeviceModelPackage::open_demo_bsim4().device("nmos") {
            Some(icstudio_models::DeviceModel::Bsim4(card)) => *card,
            other => panic!("open_demo_bsim4 must declare an nmos card: {other:?}"),
        };
        let mut card = card;
        card.width = 1.0e-3;
        card.u0 = 0.8;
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
                offset: 0.9,
                amplitude: 0.1,
                frequency: 1.0e7,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("RD", vdd, output, 10_000.0);
        circuit.bsim4_mosfet("M1", output, input, ground, ground, card);
        circuit
    }

    /// Deterministic evaluation point for the charge Jacobian
    /// checks: DC node coefficients `dc_nodes` (node order of the
    /// builders above), 0.01-scale harmonic coefficients and
    /// 2e-4-scale branch coefficients, as in
    /// `mosfet_jacobian_matches_finite_differences`. Every sample
    /// stays in strong-inversion saturation (overdrive ~0.5-0.6 V,
    /// all samples at least ~0.25 V from the threshold kink and from
    /// the triode boundary), where both charge models are smooth.
    fn charge_eval_point(context: &HbContext, dc_nodes: [f64; 3]) -> Vec<f64> {
        let harmonics = 2;
        let n = context.unknowns;
        let mut x = vec![0.0; HbContext::blocks(harmonics) * n];
        for block in 0..HbContext::blocks(harmonics) {
            for (unknown, slot) in x[block * n..(block + 1) * n].iter_mut().enumerate() {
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
        x
    }

    #[test]
    fn charge_level1_jacobian_matches_finite_differences() {
        // G0 extension (phase 2): the full HB Jacobian — conduction
        // plus `jk w0 * DFT * diag(dQ/dV) * IDFT` charge blocks,
        // with the PMOS `forward_frame` mirror — against central
        // finite differences of the HB residual, at the same
        // `1e-6` relative band as the conduction-only checks.
        // Band derivation: the Level-1 capacitance matrix is the
        // models crate's central FD of the charge functions
        // (step `1e-6 * max(|bias|, 0.1)`), and `fd_worst`
        // perturbs harmonic coefficients by
        // `1e-6 * max(|x|, 0.1)`; at this smooth (saturation,
        // away-from-kink) evaluation point both are
        // `O(h^2)`-accurate approximations of the same analytic
        // derivative with rounding amplified by only `1/h ~ 1e6`
        // against charge/displacement scales that are O(1) in the
        // `|diff| / (1 + |fd|)` metric, so the conduction-only
        // `1e-6` band carries over. The printed worst values
        // record the actual margin.
        for pmos in [false, true] {
            let circuit = charge_mosfet_circuit(pmos);
            let options = HbOptions {
                period: 1.0e-7,
                harmonics: 2,
                ..HbOptions::default()
            };
            let context = circuit.hb_context(&options).unwrap();
            assert!(context.has_charge, "fixture must be charge-bearing");
            let dc_nodes = if pmos {
                [1.8, 0.8, 0.9]
            } else {
                [1.8, 1.0, 1.6]
            };
            let x = charge_eval_point(&context, dc_nodes);
            let (worst_rel, worst_abs) = fd_worst(&circuit, &context, &x, 2);
            println!(
                "hb charge level1 (pmos={pmos}) jacobian fd: worst_rel = {worst_rel:e}, worst_abs = {worst_abs:e}"
            );
            assert!(
                worst_rel < 1e-6,
                "pmos={pmos} worst relative diff {worst_rel:e}"
            );
        }
    }

    #[test]
    fn charge_bsim_jacobian_matches_finite_differences() {
        // G0 extension (phase 2) for the BSIM4 subset. This circuit's
        // HB Jacobian charge blocks are central finite differences
        // of the card charge evaluator over terminal voltages
        // (step `1e-6 * max(|V_term|, 0.1)`), and its conduction
        // derivatives are the card's own central FDs, so the
        // comparison against `fd_worst`'s central FD of the residual
        // is FD-against-FD. Band derivation: at the smooth
        // strong-inversion evaluation point (Vgs ~0.9 V against
        // Vth ~0.4 V, Vds ~1.6 V; no sample crosses the subset's
        // charge threshold kink at Vgs = Vth, and no conduction
        // region boundary) both FDs approximate the same analytic
        // derivatives with `O(h^2)` truncation at `h ~ 1e-6` and
        // rounding amplified by `1/h ~ 1e6` on O(1)-scale currents/
        // charges — the same error budget as the Level-1 charge
        // check, so the asserted band is again `1e-6`. The printed
        // worst value records the actual margin; if a future card
        // change forces a wider band it must be derived here, not
        // silently widened.
        let circuit = charge_bsim_circuit();
        let options = HbOptions {
            period: 1.0e-7,
            harmonics: 2,
            ..HbOptions::default()
        };
        let context = circuit.hb_context(&options).unwrap();
        assert!(context.has_charge, "fixture must be charge-bearing");
        let x = charge_eval_point(&context, [1.8, 0.9, 1.6]);
        let (worst_rel, worst_abs) = fd_worst(&circuit, &context, &x, 2);
        println!(
            "hb charge bsim jacobian fd: worst_rel = {worst_rel:e}, worst_abs = {worst_abs:e}"
        );
        assert!(worst_rel < 1e-6, "worst relative diff {worst_rel:e}");
    }

    #[test]
    fn displacement_harmonics_conserve_charge_and_have_zero_dc() {
        // Conservation identities of the Q-sampling conversion, on a
        // real Level-1 fixture (demo capacitances, micron geometry):
        // per-sample `sum Q == 0` must give DC displacement exactly
        // zero and `sum_terminals I^disp_k == 0` for every block k.
        // Tolerances are relative to the largest displacement entry
        // (rounding in the model telescoping sum and the DFT);
        // the DC block is asserted exactly zero because the
        // displacement operator annihilates it by construction.
        let model = crate::MosfetModel::nmos(0.4, 2.0e-4).with_demo_capacitances();
        let harmonics = 3;
        let samples = 3 * (2 * harmonics + 1);
        let tables = DftTables::new(samples, harmonics);
        let omega0 = 2.0 * std::f64::consts::PI / 1.0e-3;
        let mut charge_samples: Vec<[f64; 4]> = Vec::with_capacity(samples);
        let mut q_scale = 0.0f64;
        let mut worst_q_sum = 0.0f64;
        for m in 0..samples {
            let theta = 2.0 * std::f64::consts::PI * m as f64 / samples as f64;
            let vd = 1.2 + 0.25 * theta.sin();
            let vg = 0.9 + 0.3 * (2.0 * theta + 0.4).sin();
            let vs = 0.05 + 0.02 * theta.cos();
            let vb = 0.1 * (theta + 1.0).cos();
            let charges = model.terminal_charges_at_temperature(
                vg - vs,
                vd - vs,
                vb - vs,
                10.0e-6,
                1.0e-6,
                icstudio_models::NOMINAL_TEMPERATURE_K,
            );
            let physical = physical_charges(&charges, 1.0);
            q_scale = q_scale.max(physical.iter().map(|q| q.abs()).fold(0.0, f64::max));
            worst_q_sum = worst_q_sum.max(physical.iter().sum::<f64>().abs());
            charge_samples.push(physical);
        }
        println!("charge conservation: worst |sum Q| = {worst_q_sum:e} at q_scale = {q_scale:e}");
        assert!(q_scale > 0.0, "fixture charges must be nonzero");
        assert!(
            worst_q_sum <= 1e-12 * q_scale,
            "per-sample charge sum {worst_q_sum:e} over 1e-12 * {q_scale:e}"
        );

        let displacement = hb_displacement_harmonics(&charge_samples, harmonics, omega0, &tables);
        assert_eq!(displacement.len(), 2 * harmonics + 1);
        for (terminal, value) in displacement[0].iter().enumerate() {
            assert_eq!(
                *value, 0.0,
                "DC displacement terminal {terminal} must be exactly 0"
            );
        }
        let scale = displacement
            .iter()
            .flatten()
            .map(|v| v.abs())
            .fold(0.0, f64::max);
        let mut worst_sum = 0.0f64;
        for entries in displacement.iter() {
            worst_sum = worst_sum.max(entries.iter().sum::<f64>().abs());
        }
        println!(
            "displacement conservation: worst |sum I^disp_k| = {worst_sum:e} at scale = {scale:e}"
        );
        assert!(scale > 0.0, "fixture displacement must be nonzero");
        assert!(
            worst_sum <= 1e-12 * scale,
            "terminal displacement sum {worst_sum:e} over 1e-12 * {scale:e}"
        );
    }

    #[test]
    fn weighted_and_tail_ratios_fail_on_non_finite_denominator() {
        // One unknown, one harmonic block: x has three blocks of length 1.
        let context = HbContext {
            period: 1.0e-3,
            omega0: 2.0 * std::f64::consts::PI / 1.0e-3,
            unknowns: 1,
            voltage_unknowns: 1,
            node_count: 2,
            temperature_k: 300.0,
            linear_g: Matrix::zeros(1),
            linear_susc: Matrix::zeros(1),
            source_rhs: vec![0.0],
            has_nonlinear: false,
            has_charge: false,
        };
        let settings = AccuracyMode::Moderate.settings();
        // Finite residual over an overflowing (infinite) row scale must
        // fail the gate, not read as a zero ratio.
        let evaluation = HbEvaluation {
            residual: vec![1.0, 0.0, 0.0],
            jacobian: Matrix::zeros(3),
            rhs_equiv: vec![f64::INFINITY, 0.0, 0.0],
        };
        let ratio = hb_weighted_ratio(&[0.0, 0.0, 0.0], &evaluation, &context, &settings);
        assert_eq!(ratio, f64::INFINITY, "weighted ratio {ratio:e}");
        // Finite tail over an infinite scale (non-tail block overflows).
        let tail = hb_tail_ratio(&[f64::INFINITY, 1.0, 0.0], 1, &context, &settings);
        assert_eq!(tail, f64::INFINITY, "tail ratio {tail:e}");
        // Finite paths are unchanged: zero residual is a zero ratio.
        let clean = HbEvaluation {
            residual: vec![0.0],
            jacobian: Matrix::zeros(1),
            rhs_equiv: vec![0.0],
        };
        assert_eq!(hb_weighted_ratio(&[0.0], &clean, &context, &settings), 0.0);
    }
}
