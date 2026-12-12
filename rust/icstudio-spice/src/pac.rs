//! Periodic AC (PAC) analysis: small-signal sideband response about a
//! harmonic-balance periodic steady state (phase-0 spike).
//!
//! [`Circuit::periodic_ac`] linearizes the circuit about the
//! single-tone HB trajectory at the LO period (`1/period`, exactly as
//! in [`crate::hb`]) and solves, for each requested input frequency,
//! the complex sideband block system for the response at
//! `f_in + k*f0`, `k = -H..=H`. This is the textbook PAC formulation
//! from public numerical-methods literature (clean-room: no
//! proprietary formulation is used). No simulate/CLI/MCP/GUI surface
//! is added by this spike.
//!
//! ## Formulation and conventions
//!
//! The large-signal trajectory `x0(t)` is the HB solution (node
//! voltages at `M = 3 * (2H + 1)` samples, duplicated endpoint
//! dropped). At every sample the device terms of
//! [`crate::hb::sample_device_terms`] give the conduction Jacobian
//! `J_m` and the charge capacitance matrix `C_m = dQ/dV` over the
//! circuit unknowns (in [`Circuit::unknowns`] order: node voltages,
//! then voltage-source/inductor branch currents). Their complex
//! Fourier coefficients `J~_q`, `C~_q` for `q = -2H..=2H` come from
//! the HB DFT tables at `2H` harmonics over the `M` samples:
//! a real series `F0 + sum_k (a_k cos k*theta + b_k sin k*theta)` maps
//! to `F~_0 = a_0`, `F~_q = (a_q - j*b_q)/2` for `q > 0`, and
//! `F~_-q = conj(F~_q)` (the series is real). This convention is
//! pinned by the S1 gate in `tests/pac.rs` (the `k = 0` block must
//! reproduce [`Circuit::ac`]) and by the finite-difference Jacobian
//! gate in this module's tests.
//!
//! For a small signal at `w_in` the sideband phasors `X_k` (the
//! physical response to a cosine/phasor-1 input is
//! `Re[sum_k X_k e^{j(w_in + k w0)t}]`) satisfy, per sideband row
//! `k` and column block `p`,
//!
//! ```text
//! A[k,p] = delta_kp * L(w_in + k*w0) + J~_{k-p} + j*(w_in + k*w0) * C~_{k-p}
//! L(w)   = G + j*w*S
//! ```
//!
//! where `G`/`S` are the HB context's `linear_g`/`linear_susc`
//! (resistors and branch couplings in `G`; capacitors `C` and
//! inductors `-L` on their branch diagonal in `S`; the `GMIN` shunt
//! is stamped into `G` by the HB context and is therefore part of
//! `L` — the same convention as HB and AC). The displacement term
//! carries the *row* sideband frequency `w_in + k*w0`, because the
//! charge variation `C(t) dx(t)` is differentiated at its own
//! output frequency. The right-hand side is the probe drive
//! (unit phasor) in the `k = 0` block only, using the
//! [`Circuit::driven_rhs`] pattern generalised by the block offset:
//! a voltage-source probe sets its branch row to 1, a current-source
//! probe injects at its positive node (and extracts at its negative
//! node). The dense complex block system, size `(2H + 1) * n`, is
//! solved directly with [`crate::linalg::solve_complex`].
//!
//! Acceptance is the weighted complex residual ratio (the HB
//! row-scale pattern: `|R_i| / (tol_i + reltol * (sum_j |A_ij X_j| +
//! |B_i|))`, `tol` = `abstol` on node rows and `vntol` on branch
//! rows) at most one, checked in [`Circuit::periodic_ac`] itself.
//! The sideband tail ratio (extreme sidebands `k = +/-H` against
//! `tol + reltol * max_k |X_k|`, per unknown kind) is *reported*
//! only: the S4 evidence in `tests/pac.rs` shows it does not
//! discriminate accuracy at the spike's fixtures (the diode
//! detector's genuine `k = +/-5` sidebands sit far above a Liberal
//! tail tolerance while agreeing with the transient reference
//! inside the derived band), so gating on it would refuse correct
//! answers. Revisit if a future phase runs at Moderate/Conservative
//! on fixtures whose spectra have decayed.
//!
//! ## Scope and named rejections
//!
//! Everything [`crate::hb`] rejects is inherited by name through
//! the HB context/trajectory (sine-only LO, no pulse/PWL/damped
//! sine, no AC-phasor-only source as the LO, no autonomous circuit,
//! no Verilog-A). PAC additionally requires a named
//! `input_source` (an independent source element; there is no
//! default) and rejects by name: an unknown `input_source` (the
//! available independent sources are listed), more than 64 input
//! frequencies (each point is a dense `(2H+1)n` complex LU whose
//! cost grows as `((2H+1)n)^3`; at the 900 cap one point is a
//! ~900^3-complex-operation factorization, so 64 points bounds a
//! worst-case sweep to ~4.7e10 such operations — already generous,
//! see the S5 measurement in `tests/pac.rs`), and any input
//! frequency within relative tolerance `1e-9` of a DC crossing
//! `f_in + k*f0 = 0` for `|k| <= H` (the same relative tolerance
//! the HB sine-frequency check uses; at a crossing a sideband sits
//! exactly at DC, where the phasor/block picture degenerates).
//! The probe element's own stored DC/waveform value participates
//! in the HB trajectory exactly as stamped (typically a zero-DC
//! current source); its stored AC phasor is not used — the PAC
//! drive is the unit phasor above, and an AC-phasor-only probe
//! element is rejected by the inherited HB rule.
//!
//! The HB budgets (Newton iterations/evaluations) are the
//! [`HbOptions::default`] budgets in this spike.
//!
//! ## Periodic transfer functions (PXF, phase-0 spike)
//!
//! [`Circuit::periodic_pxf`] reuses exactly this block system with
//! several probe drives: for each named input source and each input
//! frequency it solves for the sideband phasors at every node, so
//! one call returns the periodic transfer columns
//! `values[probe][frequency][sideband][node]` (see
//! [`PxfSolution`]). The formulation, conventions, acceptance, and
//! inherited HB rejections are PAC's unchanged; PXF additionally
//! rejects an empty probe list, duplicate probe names, and more
//! than [`PXF_MAX_PROBES`] probes, each by name.
//!
//! Reuse and cost, stated honestly (no multi-RHS reuse): the HB
//! trajectory and the conversion coefficients are computed ONCE
//! and shared by all probes, but `linalg` has no factor/solve
//! split — [`crate::linalg::solve_complex`] clones the matrix and
//! LU-factorizes it on every call — so there is NO
//! LU-factorization or multi-RHS reuse across probes. Each
//! (probe, frequency) pair re-assembles its block system and
//! re-solves it; a PXF call costs one trajectory plus
//! `probes * points` point solves. The measured split behind this
//! choice is printed by the timing unit gate in this module
//! (debug build): at the diode fixture (block 63) assembly takes
//! ~1.7e-4 s/call against ~4.7e-4 s/call for `solve_complex`, and
//! against a ~3.2e-2 s whole `periodic_ac` run (the S5 median in
//! `tests/pac.rs`) assembly is roughly half a percent of run time
//! — below the spike's 20%-of-run-time bar, so the simple
//! per-probe loop (re-assemble + re-solve, sharing only the
//! trajectory/coefficients) is the honest strategy, and assembly
//! reuse would save under a percent of whole-run time at the
//! fixture while adding a second assembly path. The graded work
//! cap is therefore TOTAL work across probes:
//! `probes * points * block^3 <= PAC_MAX_WORK_UNITS`, the same
//! budget as one PAC call.

use crate::{
    AccuracyMode, AccuracySettings, Circuit, Complex, Element, HbOptions, SimError,
    hb::{DftTables, HbContext, dft_from_samples, sample_device_terms},
    invalid,
    linalg::{Matrix, solve_complex},
};

/// Hard cap on PAC input-frequency points. Each point costs a dense
/// complex LU of size `(2H + 1) * n` (at the shared 900 block cap),
/// so the point count is capped separately from the block size;
/// see the module docs and the S5 gate for the arithmetic.
pub(crate) const PAC_MAX_INPUT_POINTS: usize = 64;

/// Graded work cap in block-cubed units: `points * ((2H + 1) * n)^3`
/// must not exceed this budget. Calibrated by the S5 gate's measured
/// dense-LU work rate (~1.28e8 block³-units/s in a release build on
/// the spike fixture machine; ~7.7e6/s in debug), so the budget
/// bounds one `periodic_ac` call to roughly sixteen seconds of LU
/// work in release — a deliberately maximal request (block 900,
/// 2 points) stays admissible while accidental hundred-point
/// sweeps at the block cap are refused by name before any solve.
pub(crate) const PAC_MAX_WORK_UNITS: u64 = 2_000_000_000;

/// Hard cap on PXF probe sources per call. Each probe multiplies
/// the number of point solves (there is no multi-RHS reuse), so
/// the probe count is capped separately from the block size; the
/// graded total-work cap [`PAC_MAX_WORK_UNITS`] then binds long
/// before this cap at large blocks (at block 882 even a second
/// probe at 2 points exceeds the budget), while at small blocks
/// this cap bounds the RHS/column count a single call can request.
pub(crate) const PXF_MAX_PROBES: usize = 8;

/// Relative tolerance for the DC-crossing rejection, mirroring the
/// HB sine-frequency tolerance (`1e-9` relative to the larger of
/// the two compared frequencies).
const PAC_DC_CROSSING_REL_TOL: f64 = 1.0e-9;

/// Options for [`Circuit::periodic_ac`].
#[derive(Debug, Clone, PartialEq)]
pub struct PacOptions {
    /// LO period in seconds (the HB trajectory period); `f0 =
    /// 1/period` is the sideband spacing. Every sine source must
    /// have frequency `1/period` (the inherited HB rule).
    pub period: f64,
    /// Number of retained sidebands each way, `H` in `1..=10` (the
    /// shared HB cap `(2H + 1) * n <= 900` applies).
    pub harmonics: usize,
    /// Named independent source element driven with a unit phasor
    /// in the `k = 0` block. Required: there is no default probe.
    pub input_source: String,
    /// Input (probe) frequencies in Hz, at most
    /// [`PAC_MAX_INPUT_POINTS`] and within the graded work cap
    /// [`PAC_MAX_WORK_UNITS`], each finite and positive and clear
    /// of every DC crossing `f_in + k*f0 = 0`, `|k| <= H`.
    pub input_frequencies: Vec<f64>,
}

impl PacOptions {
    /// Validates the options against the circuit unknown count `n`:
    /// the shared HB caps (period, harmonics, block size) via
    /// [`HbOptions::validate`], then the PAC-specific rules.
    pub(crate) fn validate(&self, unknowns: usize) -> Result<(), SimError> {
        if self.input_source.trim().is_empty() {
            return Err(invalid(
                "PAC input_source is required (there is no default probe in this \
                 spike): name an independent source element to drive with a unit \
                 phasor",
            ));
        }
        let hb = HbOptions {
            period: self.period,
            harmonics: self.harmonics,
            ..HbOptions::default()
        };
        hb.validate(unknowns)?;
        if self.input_frequencies.is_empty() {
            return Err(invalid(
                "PAC input_frequencies must contain at least one frequency (Hz)",
            ));
        }
        if self.input_frequencies.len() > PAC_MAX_INPUT_POINTS {
            return Err(invalid(format!(
                "PAC input point count {} exceeds the cap {}: each point solves a \
                 dense complex block system of size (2H+1)*n by LU (cost ~ \
                 ((2H+1)*n)^3), so the sweep length is capped separately from the \
                 block-size cap; reduce the number of input frequencies",
                self.input_frequencies.len(),
                PAC_MAX_INPUT_POINTS
            )));
        }
        let block = (2 * self.harmonics + 1) as u64 * unknowns as u64;
        let work = (block as u128).pow(3) * self.input_frequencies.len() as u128;
        if work > PAC_MAX_WORK_UNITS as u128 {
            return Err(invalid(format!(
                "PAC work estimate {work} block^3-units ({} points x block \
                 {block}^3) exceeds the cap {PAC_MAX_WORK_UNITS}: each point \
                 solves a dense complex block system by LU, so reduce the \
                 harmonic count, the input-point count, or the circuit size",
                self.input_frequencies.len()
            )));
        }
        validate_input_frequency_values(
            "PAC",
            self.period,
            self.harmonics,
            &self.input_frequencies,
        )?;
        Ok(())
    }

    /// The HB options for the trajectory this PAC run linearizes
    /// about (shared caps and default budgets).
    fn hb_options(&self) -> HbOptions {
        HbOptions {
            period: self.period,
            harmonics: self.harmonics,
            ..HbOptions::default()
        }
    }
}

/// Shared finite/positive and DC-crossing checks for PAC/PXF input
/// frequencies (`label` is `"PAC"` or `"PXF"` and prefixes every
/// message, so PAC's named errors are unchanged).
fn validate_input_frequency_values(
    label: &str,
    period: f64,
    harmonics: usize,
    frequencies: &[f64],
) -> Result<(), SimError> {
    let f0 = 1.0 / period;
    for (index, frequency) in frequencies.iter().enumerate() {
        if !frequency.is_finite() || *frequency <= 0.0 {
            return Err(invalid(format!(
                "{label} input_frequencies[{index}] must be finite and positive \
                 (Hz), got {frequency:e}"
            )));
        }
        for k in -(harmonics as i64)..=(harmonics as i64) {
            let crossing = -(k as f64) * f0;
            let tolerance = PAC_DC_CROSSING_REL_TOL * frequency.abs().max(crossing.abs());
            if (frequency - crossing).abs() <= tolerance {
                return Err(invalid(format!(
                    "{label} input frequency {frequency:e} Hz crosses DC at \
                     sideband k = {k} (f_in + k*f0 = 0 within relative \
                     tolerance {PAC_DC_CROSSING_REL_TOL:e}, f0 = {f0:e} Hz, \
                     harmonics = {harmonics}): a sideband would sit exactly at \
                     DC, where the sideband phasor picture degenerates; move \
                     the input frequency clear of every -k*f0"
                )));
            }
        }
    }
    Ok(())
}

/// Options for [`Circuit::periodic_pxf`].
#[derive(Debug, Clone, PartialEq)]
pub struct PxfOptions {
    /// LO period in seconds (the HB trajectory period); `f0 =
    /// 1/period` is the sideband spacing. Every sine source must
    /// have frequency `1/period` (the inherited HB rule).
    pub period: f64,
    /// Number of retained sidebands each way, `H` in `1..=10` (the
    /// shared HB cap `(2H + 1) * n <= 900` applies).
    pub harmonics: usize,
    /// Named independent source elements, each driven in turn
    /// with a unit phasor in the `k = 0` block: one transfer
    /// column per entry, in entry order. Between 1 and
    /// [`PXF_MAX_PROBES`] distinct names; there is no default.
    pub input_sources: Vec<String>,
    /// Input (probe) frequencies in Hz, at most
    /// [`PAC_MAX_INPUT_POINTS`] per probe and within the graded
    /// TOTAL work cap `probes * points * block^3 <=`
    /// [`PAC_MAX_WORK_UNITS`], each finite and positive and clear
    /// of every DC crossing `f_in + k*f0 = 0`, `|k| <= H`.
    pub input_frequencies: Vec<f64>,
}

impl PxfOptions {
    /// Validates the options against the circuit unknown count
    /// `n`: the PXF probe-list rules, the shared HB caps via
    /// [`HbOptions::validate`], then the PAC frequency rules with
    /// the work budget multiplied by the probe count (the budget
    /// is total work, because each probe re-solves by LU — there
    /// is no multi-RHS reuse; see the module docs).
    pub(crate) fn validate(&self, unknowns: usize) -> Result<(), SimError> {
        if self.input_sources.is_empty() {
            return Err(invalid(
                "PXF input_sources must contain at least one probe source \
                 (there is no default probe in this spike): name the \
                 independent source element(s) to drive with a unit phasor",
            ));
        }
        for (index, source) in self.input_sources.iter().enumerate() {
            if source.trim().is_empty() {
                return Err(invalid(format!(
                    "PXF input_sources[{index}] is required: name an \
                     independent source element to drive with a unit \
                     phasor (entry {index} of {:?} is blank)",
                    self.input_sources
                )));
            }
        }
        if self.input_sources.len() > PXF_MAX_PROBES {
            return Err(invalid(format!(
                "PXF probe count {} exceeds the cap {PXF_MAX_PROBES}: each \
                 probe re-solves a dense complex block system by LU at \
                 every input frequency (there is no multi-RHS reuse), so \
                 the probe count is capped separately from the block-size \
                 cap; reduce the number of input sources",
                self.input_sources.len()
            )));
        }
        for later in 0..self.input_sources.len() {
            for earlier in 0..later {
                if self.input_sources[earlier] == self.input_sources[later] {
                    return Err(invalid(format!(
                        "PXF input_sources contains duplicate probe '{}' at \
                         indices {earlier} and {later}: each named source \
                         may appear only once (a repeated probe would \
                         duplicate a transfer column)",
                        self.input_sources[later]
                    )));
                }
            }
        }
        let hb = HbOptions {
            period: self.period,
            harmonics: self.harmonics,
            ..HbOptions::default()
        };
        hb.validate(unknowns)?;
        if self.input_frequencies.is_empty() {
            return Err(invalid(
                "PXF input_frequencies must contain at least one frequency (Hz)",
            ));
        }
        if self.input_frequencies.len() > PAC_MAX_INPUT_POINTS {
            return Err(invalid(format!(
                "PXF input point count {} exceeds the cap {PAC_MAX_INPUT_POINTS}: \
                 each point and probe solves a dense complex block system of \
                 size (2H+1)*n by LU (cost ~ ((2H+1)*n)^3), so the sweep \
                 length is capped separately from the block-size cap; reduce \
                 the number of input frequencies",
                self.input_frequencies.len()
            )));
        }
        let block = (2 * self.harmonics + 1) as u64 * unknowns as u64;
        let work = (block as u128).pow(3)
            * self.input_frequencies.len() as u128
            * self.input_sources.len() as u128;
        if work > PAC_MAX_WORK_UNITS as u128 {
            return Err(invalid(format!(
                "PXF work estimate {work} block^3-units ({} probes x {} points \
                 x block {block}^3) exceeds the cap {PAC_MAX_WORK_UNITS}: the \
                 budget is total work across all probes because each probe \
                 re-solves a dense complex block system by LU (there is no \
                 multi-RHS reuse), so reduce the probe count, the harmonic \
                 count, the input-point count, or the circuit size",
                self.input_sources.len(),
                self.input_frequencies.len()
            )));
        }
        validate_input_frequency_values(
            "PXF",
            self.period,
            self.harmonics,
            &self.input_frequencies,
        )?;
        Ok(())
    }

    /// The HB options for the trajectory this PXF run linearizes
    /// about (shared caps and default budgets).
    fn hb_options(&self) -> HbOptions {
        HbOptions {
            period: self.period,
            harmonics: self.harmonics,
            ..HbOptions::default()
        }
    }
}

/// Result of a [`Circuit::periodic_ac`] run.
///
/// `values[f][k][node]` is the complex sideband phasor at input
/// frequency index `f`, sideband offset `k` (see
/// `sideband_offsets`, `-H..=H`), and node index into `nodes`
/// (ground first, exactly zero). Branch currents are not exposed as
/// nodes, matching [`crate::AcSolution`]. `residual_ratio` and
/// `tail_ratio` are the maxima over input frequencies (tail is
/// reported, not gated — see the module docs). The `hb_*` fields
/// describe the harmonic-balance trajectory that was linearized
/// about.
#[derive(Debug, Clone, PartialEq)]
pub struct PacSolution {
    pub period: f64,
    pub harmonics: usize,
    pub input_frequencies: Vec<f64>,
    pub sideband_offsets: Vec<i32>,
    pub nodes: Vec<String>,
    pub values: Vec<Vec<Vec<Complex>>>,
    pub samples_per_period: usize,
    pub residual_ratio: f64,
    pub tail_ratio: f64,
    pub hb_newton_iterations: usize,
    pub hb_residual_ratio: f64,
    pub hb_tail_ratio: f64,
}

impl PacSolution {
    /// The sideband phasor at input-frequency index `f`, sideband
    /// offset `k`, and `node` (a cosine input of unit phasor
    /// produces `Re[X_k * e^{j*(w_in + k*w0)*t}]` at that node).
    pub fn value_at(
        &self,
        frequency_index: usize,
        offset: i32,
        node: &str,
    ) -> Result<Complex, SimError> {
        let node_index = self
            .nodes
            .iter()
            .position(|name| name == node)
            .ok_or_else(|| invalid(format!("unknown node '{node}'")))?;
        let k_index = self
            .sideband_offsets
            .iter()
            .position(|&candidate| candidate == offset)
            .ok_or_else(|| {
                invalid(format!(
                    "sideband offset {offset} outside -{}..={}",
                    self.harmonics, self.harmonics
                ))
            })?;
        self.values
            .get(frequency_index)
            .and_then(|per_frequency| per_frequency.get(k_index))
            .and_then(|per_sideband| per_sideband.get(node_index))
            .copied()
            .ok_or_else(|| {
                invalid(format!(
                    "input frequency index {frequency_index} out of range"
                ))
            })
    }
}

/// Result of a [`Circuit::periodic_pxf`] run.
///
/// Layout: `values[probe][frequency][sideband][node]` — probe
/// index into `input_sources`, input-frequency index into
/// `input_frequencies`, sideband offset by `sideband_offsets`
/// (`-H..=H`), node index into `nodes` (ground first, exactly
/// zero). Branch currents are not exposed as nodes, matching
/// [`PacSolution`]. `residual_ratio` and `tail_ratio` are the
/// maxima over all (probe, frequency) solves (tail is reported,
/// not gated — see the module docs). The `hb_*` fields are
/// single values because the HB trajectory is computed ONCE and
/// shared by every probe column.
#[derive(Debug, Clone, PartialEq)]
pub struct PxfSolution {
    pub period: f64,
    pub harmonics: usize,
    pub input_sources: Vec<String>,
    pub input_frequencies: Vec<f64>,
    pub sideband_offsets: Vec<i32>,
    pub nodes: Vec<String>,
    pub values: Vec<Vec<Vec<Vec<Complex>>>>,
    pub samples_per_period: usize,
    pub residual_ratio: f64,
    pub tail_ratio: f64,
    pub hb_newton_iterations: usize,
    pub hb_residual_ratio: f64,
    pub hb_tail_ratio: f64,
}

impl PxfSolution {
    /// The sideband phasor for probe index `probe_index` (into
    /// `input_sources`), input-frequency index
    /// `frequency_index`, sideband offset `k`, and `node` (a
    /// cosine input of unit phasor through that probe produces
    /// `Re[X_k * e^{j*(w_in + k*w0)*t}]` at that node).
    pub fn value_at(
        &self,
        probe_index: usize,
        frequency_index: usize,
        offset: i32,
        node: &str,
    ) -> Result<Complex, SimError> {
        let node_index = self
            .nodes
            .iter()
            .position(|name| name == node)
            .ok_or_else(|| invalid(format!("unknown node '{node}'")))?;
        let k_index = self
            .sideband_offsets
            .iter()
            .position(|&candidate| candidate == offset)
            .ok_or_else(|| {
                invalid(format!(
                    "sideband offset {offset} outside -{}..={}",
                    self.harmonics, self.harmonics
                ))
            })?;
        if probe_index >= self.input_sources.len() {
            return Err(invalid(format!(
                "PXF probe index {probe_index} out of range ({} probes)",
                self.input_sources.len()
            )));
        }
        if frequency_index >= self.input_frequencies.len() {
            return Err(invalid(format!(
                "PXF input frequency index {frequency_index} out of range ({} frequencies)",
                self.input_frequencies.len()
            )));
        }
        self.values[probe_index][frequency_index]
            .get(k_index)
            .and_then(|per_sideband| per_sideband.get(node_index))
            .copied()
            .ok_or_else(|| invalid("PXF sideband value missing (internal layout defect)"))
    }

    /// Index of probe source `name` in `input_sources`.
    pub fn probe_index_of(&self, name: &str) -> Result<usize, SimError> {
        self.input_sources
            .iter()
            .position(|candidate| candidate == name)
            .ok_or_else(|| {
                invalid(format!(
                    "unknown PXF probe '{name}' (probes: [{}])",
                    self.input_sources.join(", ")
                ))
            })
    }
}

/// Independent source element names, in element order.
fn independent_source_names(circuit: &Circuit) -> Vec<String> {
    circuit
        .elements()
        .iter()
        .filter_map(|element| match element {
            Element::VoltageSource { name, .. } | Element::CurrentSource { name, .. } => {
                Some(name.clone())
            }
            _ => None,
        })
        .collect()
}

/// Complex Fourier coefficients `F~_q`, `q = -max_q..=max_q`, of
/// flattened per-sample vectors from real DFT coefficients
/// `[DC, 1cos, 1sin, ...]`: `F~_0 = a0`, `F~_q = (a_q - j b_q)/2`
/// for `q > 0`, `F~_-q = conj(F~_q)`. Indexed by `q + max_q`.
fn complex_coefficients(real_coefficients: &[f64], max_q: usize, count: usize) -> Vec<Complex> {
    let mut complex = vec![Complex::ZERO; (2 * max_q + 1) * count];
    for entry in 0..count {
        complex[max_q * count + entry] = Complex::real(real_coefficients[entry]);
    }
    for q in 1..=max_q {
        let cos_block = (2 * q - 1) * count;
        let sin_block = (2 * q) * count;
        for entry in 0..count {
            let value = Complex::new(
                real_coefficients[cos_block + entry] / 2.0,
                -real_coefficients[sin_block + entry] / 2.0,
            );
            complex[(max_q + q) * count + entry] = value;
            complex[(max_q - q) * count + entry] = value.conj();
        }
    }
    complex
}

/// Reshapes flattened complex coefficients (block-major over
/// `q = -max_q..=max_q`, each block a row-major `n x n` matrix) into
/// one matrix per `q`, indexed by `q + max_q`.
fn coefficients_to_matrices(flat: &[Complex], max_q: usize, n: usize) -> Vec<Matrix<Complex>> {
    (0..2 * max_q + 1)
        .map(|block| {
            let mut matrix: Matrix<Complex> = Matrix::zeros(n);
            for i in 0..n {
                for j in 0..n {
                    matrix.set(i, j, flat[block * n * n + i * n + j]);
                }
            }
            matrix
        })
        .collect()
}

/// Complex Fourier coefficients `J~_q`/`C~_q`, `q = -2H..=2H` (each
/// indexed by `q + 2H`), of the per-sample device Jacobians along
/// `samples` (one full unknown vector per sample, node-voltage
/// prefix read). The sample count is taken from `samples`, so
/// callers may evaluate the trajectory on a different grid (the
/// S4 M-vs-2M gate does exactly that).
pub(crate) fn pac_conversion_coefficients(
    circuit: &Circuit,
    context: &HbContext,
    samples: &[Vec<f64>],
    harmonics: usize,
) -> (Vec<Matrix<Complex>>, Vec<Matrix<Complex>>) {
    let n = context.unknowns;
    let sample_count = samples.len();
    let mut flat_j = vec![0.0; sample_count * n * n];
    let mut flat_c = vec![0.0; sample_count * n * n];
    for (m, xm) in samples.iter().enumerate() {
        let (_, jm, cm, _, _) = sample_device_terms(circuit, context, xm);
        for i in 0..n {
            for j in 0..n {
                flat_j[m * n * n + i * n + j] = jm.get(i, j);
                flat_c[m * n * n + i * n + j] = cm.get(i, j);
            }
        }
    }
    let max_q = 2 * harmonics;
    let tables = DftTables::new(sample_count, max_q);
    let real_j = dft_from_samples(&flat_j, max_q, n * n, &tables);
    let real_c = dft_from_samples(&flat_c, max_q, n * n, &tables);
    (
        coefficients_to_matrices(&complex_coefficients(&real_j, max_q, n * n), max_q, n),
        coefficients_to_matrices(&complex_coefficients(&real_c, max_q, n * n), max_q, n),
    )
}

/// Assembles the PAC block system for one input frequency:
/// sideband-major blocks `k = -H..=H`, unknowns in circuit order
/// within each block. `rhs_block` (length `n`) is placed in the
/// `k = 0` block only.
pub(crate) fn pac_block_system(
    context: &HbContext,
    j_tilde: &[Matrix<Complex>],
    c_tilde: &[Matrix<Complex>],
    harmonics: usize,
    input_frequency: f64,
    rhs_block: &[Complex],
) -> (Matrix<Complex>, Vec<Complex>) {
    let n = context.unknowns;
    let blocks = 2 * harmonics + 1;
    let size = blocks * n;
    let omega_in = 2.0 * std::f64::consts::PI * input_frequency;
    let g = &context.linear_g;
    let s = &context.linear_susc;
    let mut matrix: Matrix<Complex> = Matrix::zeros(size);
    for (row_block_index, k) in (-(harmonics as i64)..=(harmonics as i64)).enumerate() {
        let nu = omega_in + k as f64 * context.omega0;
        for (column_block_index, p) in (-(harmonics as i64)..=(harmonics as i64)).enumerate() {
            let q = (k - p + 2 * harmonics as i64) as usize;
            let jt = &j_tilde[q];
            let ct = &c_tilde[q];
            for i in 0..n {
                for j in 0..n {
                    let mut entry = jt.get(i, j) + Complex::new(0.0, nu) * ct.get(i, j);
                    if k == p {
                        entry = entry + Complex::new(g.get(i, j), nu * s.get(i, j));
                    }
                    matrix.set(row_block_index * n + i, column_block_index * n + j, entry);
                }
            }
        }
    }
    let mut rhs = vec![Complex::ZERO; size];
    rhs[harmonics * n..(harmonics + 1) * n].copy_from_slice(rhs_block);
    (matrix, rhs)
}

/// Weighted complex residual ratio: per row `|R_i| / (tol_i +
/// reltol * scale_i)` with `scale_i = sum_j |A_ij X_j| + |B_i|` and
/// `tol` = `abstol` for a node row, `vntol` for a branch row (the
/// [`crate::hb`] weighted-ratio pattern, complex magnitudes).
fn pac_weighted_ratio(
    matrix: &Matrix<Complex>,
    x: &[Complex],
    rhs: &[Complex],
    context: &HbContext,
    settings: &AccuracySettings,
) -> f64 {
    let n = context.unknowns;
    let mut worst = 0.0f64;
    for (row, rhs_value) in rhs.iter().enumerate() {
        let mut residual = Complex::ZERO;
        let mut scale = rhs_value.magnitude();
        for (column, value) in x.iter().enumerate() {
            let entry = matrix.get(row, column);
            residual = residual + entry * *value;
            scale += entry.magnitude() * value.magnitude();
        }
        residual = residual - *rhs_value;
        let tol = if row % n < context.voltage_unknowns {
            settings.abstol
        } else {
            settings.vntol
        };
        let magnitude = residual.magnitude();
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

/// Sideband tail ratio for one solved frequency: per unknown, the
/// larger extreme-sideband magnitude (`k = +/-H`) over
/// `tol + reltol * max_k |X_k|`, `tol` by unknown kind (`vntol` for
/// node voltages, `abstol` for branch currents). Reported only —
/// see the module docs.
fn pac_tail_ratio(
    x: &[Complex],
    harmonics: usize,
    context: &HbContext,
    settings: &AccuracySettings,
) -> f64 {
    let n = context.unknowns;
    let blocks = 2 * harmonics + 1;
    let mut worst = 0.0f64;
    for j in 0..n {
        let mut scale = 0.0f64;
        for block in 0..blocks {
            scale = scale.max(x[block * n + j].magnitude());
        }
        let tail = x[j].magnitude().max(x[(blocks - 1) * n + j].magnitude());
        let tol = if j < context.voltage_unknowns {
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

/// Per-sample unknown vectors from an HB solution's traces: node
/// voltages at the `samples_per_period` grid points (duplicated
/// endpoint dropped), branch entries zero (the device evaluators
/// read only node voltages).
fn trajectory_samples(
    node_names: &[String],
    hb_solution: &crate::HbSolution,
    unknowns: usize,
) -> Vec<Vec<f64>> {
    let mut samples = Vec::with_capacity(hb_solution.samples_per_period);
    for m in 0..hb_solution.samples_per_period {
        let mut xm = vec![0.0; unknowns];
        for (node_index, name) in node_names.iter().enumerate().skip(1) {
            xm[node_index - 1] = hb_solution.trace(name).unwrap_or(&[])[m];
        }
        samples.push(xm);
    }
    samples
}

impl Circuit {
    /// Periodic AC (PAC) analysis about the HB trajectory (see the
    /// module docs for the formulation, conventions, acceptance,
    /// and named rejections).
    ///
    /// The trajectory comes from [`Circuit::harmonic_balance`] at
    /// these options (its failures propagate by name); the HB
    /// context is rebuilt for the linear stamps and the per-sample
    /// device terms. Every input frequency then solves one dense
    /// complex block system; a singular block system or a weighted
    /// residual ratio above one is a named error carrying the
    /// frequency and harmonic context.
    pub fn periodic_ac(
        &self,
        options: &PacOptions,
        accuracy: AccuracyMode,
    ) -> Result<PacSolution, SimError> {
        options.validate(self.unknowns())?;
        let rhs_block = self
            .driven_rhs(&options.input_source, Complex::real(1.0))
            .map_err(|error| {
                invalid(format!(
                    "PAC input_source '{}' is not an independent source: {error}; \
                     available independent sources: [{}]",
                    options.input_source,
                    independent_source_names(self).join(", ")
                ))
            })?;
        let hb_options = options.hb_options();
        let context = self.hb_context(&hb_options)?;
        let hb_solution = self.harmonic_balance(&hb_options, accuracy)?;
        let harmonics = options.harmonics;
        let n = context.unknowns;
        let node_names = self.node_names().to_vec();
        let sample_count = hb_solution.samples_per_period;

        let samples = trajectory_samples(&node_names, &hb_solution, n);

        let (j_tilde, c_tilde) = pac_conversion_coefficients(self, &context, &samples, harmonics);

        let settings = accuracy.settings();
        let offsets: Vec<i32> = (-(harmonics as i32)..=(harmonics as i32)).collect();
        let mut values: Vec<Vec<Vec<Complex>>> =
            Vec::with_capacity(options.input_frequencies.len());
        let mut residual_ratio = 0.0f64;
        let mut tail_ratio = 0.0f64;
        for frequency in &options.input_frequencies {
            let (matrix, rhs) = pac_block_system(
                &context, &j_tilde, &c_tilde, harmonics, *frequency, &rhs_block,
            );
            let x = solve_complex(&matrix, &rhs).map_err(|message| {
                invalid(format!(
                    "PAC block system is singular at input frequency {frequency:e} \
                     Hz with harmonics = {harmonics} (block size {}): {message}",
                    matrix.size()
                ))
            })?;
            let ratio = pac_weighted_ratio(&matrix, &x, &rhs, &context, &settings);
            if ratio > 1.0 || ratio.is_nan() {
                return Err(invalid(format!(
                    "PAC block solve did not meet its acceptance at input \
                     frequency {frequency:e} Hz with harmonics = {harmonics}: \
                     weighted residual ratio {ratio:e} exceeds 1 (direct LU \
                     residual this large indicates an ill-conditioned block \
                     system or an assembly scaling defect, not a tolerance \
                     to widen)"
                )));
            }
            residual_ratio = residual_ratio.max(ratio);
            tail_ratio = tail_ratio.max(pac_tail_ratio(&x, harmonics, &context, &settings));
            let mut per_frequency: Vec<Vec<Complex>> = Vec::with_capacity(offsets.len());
            for block in 0..offsets.len() {
                let mut per_node = Vec::with_capacity(node_names.len());
                per_node.push(Complex::ZERO);
                for node_index in 1..node_names.len() {
                    per_node.push(x[block * n + node_index - 1]);
                }
                per_frequency.push(per_node);
            }
            values.push(per_frequency);
        }

        Ok(PacSolution {
            period: options.period,
            harmonics,
            input_frequencies: options.input_frequencies.clone(),
            sideband_offsets: offsets,
            nodes: node_names,
            values,
            samples_per_period: sample_count,
            residual_ratio,
            tail_ratio,
            hb_newton_iterations: hb_solution.newton_iterations,
            hb_residual_ratio: hb_solution.residual_ratio,
            hb_tail_ratio: hb_solution.tail_ratio,
        })
    }
}

impl Circuit {
    /// Periodic transfer functions (PXF): the PAC sideband block
    /// system solved for several named probe drives (see the
    /// module docs for the formulation, layout, reuse/cost
    /// honesty, and named rejections).
    ///
    /// The HB trajectory and conversion coefficients are computed
    /// ONCE. Each (probe, frequency) pair then re-assembles its
    /// block system and re-solves it with
    /// [`crate::linalg::solve_complex`], which clones and
    /// LU-factorizes per call: there is no multi-RHS or
    /// factorization reuse across probes (measured assembly is
    /// <1% of whole-run time at the spike fixture, so sharing the
    /// assembly would save under a percent while the LU cost —
    /// `probes * points` factorizations, bounded by the total
    /// work cap — is paid either way).
    pub fn periodic_pxf(
        &self,
        options: &PxfOptions,
        accuracy: AccuracyMode,
    ) -> Result<PxfSolution, SimError> {
        options.validate(self.unknowns())?;
        // Resolve every probe RHS before the HB trajectory, so an
        // unknown probe fails by name without paying for HB.
        let mut rhs_blocks: Vec<Vec<Complex>> = Vec::with_capacity(options.input_sources.len());
        for source in &options.input_sources {
            let rhs_block = self
                .driven_rhs(source, Complex::real(1.0))
                .map_err(|error| {
                    invalid(format!(
                        "PXF input_sources entry '{source}' is not an \
                         independent source: {error}; available independent \
                         sources: [{}]",
                        independent_source_names(self).join(", ")
                    ))
                })?;
            rhs_blocks.push(rhs_block);
        }
        let hb_options = options.hb_options();
        let context = self.hb_context(&hb_options)?;
        // The trajectory is computed ONCE for all probes.
        let hb_solution = self.harmonic_balance(&hb_options, accuracy)?;
        let harmonics = options.harmonics;
        let n = context.unknowns;
        let node_names = self.node_names().to_vec();
        let sample_count = hb_solution.samples_per_period;

        let samples = trajectory_samples(&node_names, &hb_solution, n);
        let (j_tilde, c_tilde) = pac_conversion_coefficients(self, &context, &samples, harmonics);

        let settings = accuracy.settings();
        let offsets: Vec<i32> = (-(harmonics as i32)..=(harmonics as i32)).collect();
        let probe_count = options.input_sources.len();
        let mut values: Vec<Vec<Vec<Vec<Complex>>>> = Vec::with_capacity(probe_count);
        let mut residual_ratio = 0.0f64;
        let mut tail_ratio = 0.0f64;
        for (probe_index, rhs_block) in rhs_blocks.iter().enumerate() {
            let source = &options.input_sources[probe_index];
            let mut per_probe: Vec<Vec<Vec<Complex>>> =
                Vec::with_capacity(options.input_frequencies.len());
            for frequency in &options.input_frequencies {
                let (matrix, rhs) = pac_block_system(
                    &context, &j_tilde, &c_tilde, harmonics, *frequency, rhs_block,
                );
                let x = solve_complex(&matrix, &rhs).map_err(|message| {
                    invalid(format!(
                        "PXF block system is singular at probe '{source}' \
                         (probe {probe_index} of {probe_count}), input \
                         frequency {frequency:e} Hz with harmonics = \
                         {harmonics} (block size {}): {message}",
                        matrix.size()
                    ))
                })?;
                let ratio = pac_weighted_ratio(&matrix, &x, &rhs, &context, &settings);
                if ratio > 1.0 || ratio.is_nan() {
                    return Err(invalid(format!(
                        "PXF block solve did not meet its acceptance at \
                         probe '{source}' (probe {probe_index} of \
                         {probe_count}), input frequency {frequency:e} Hz \
                         with harmonics = {harmonics}: weighted residual \
                         ratio {ratio:e} exceeds 1 (direct LU residual \
                         this large indicates an ill-conditioned block \
                         system or an assembly scaling defect, not a \
                         tolerance to widen)"
                    )));
                }
                residual_ratio = residual_ratio.max(ratio);
                tail_ratio = tail_ratio.max(pac_tail_ratio(&x, harmonics, &context, &settings));
                let mut per_frequency: Vec<Vec<Complex>> = Vec::with_capacity(offsets.len());
                for block in 0..offsets.len() {
                    let mut per_node = Vec::with_capacity(node_names.len());
                    per_node.push(Complex::ZERO);
                    for node_index in 1..node_names.len() {
                        per_node.push(x[block * n + node_index - 1]);
                    }
                    per_frequency.push(per_node);
                }
                per_probe.push(per_frequency);
            }
            values.push(per_probe);
        }

        Ok(PxfSolution {
            period: options.period,
            harmonics,
            input_sources: options.input_sources.clone(),
            input_frequencies: options.input_frequencies.clone(),
            sideband_offsets: offsets,
            nodes: node_names,
            values,
            samples_per_period: sample_count,
            residual_ratio,
            tail_ratio,
            hb_newton_iterations: hb_solution.newton_iterations,
            hb_residual_ratio: hb_solution.residual_ratio,
            hb_tail_ratio: hb_solution.tail_ratio,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DiodeModel, MosfetModel, Waveform};

    /// The graded work cap refuses maximal sweeps by name while
    /// admitting the same block at a graded-down point count:
    /// block 882 (H=10, n=42) cubed is ~6.86e8 per point, so
    /// 2 points fit the 2.0e9 budget and 3 do not.
    #[test]
    fn pac_validate_enforces_the_graded_work_cap() {
        let options = |points: usize| PacOptions {
            period: 1.0e-3,
            harmonics: 10,
            input_source: "V1".to_string(),
            input_frequencies: vec![900.0; points],
        };
        options(2).validate(42).expect("2 points at block 882 fits");
        let error = options(3)
            .validate(42)
            .expect_err("3 points at block 882 exceeds the work cap");
        assert!(
            error.0.contains("work estimate"),
            "named work-cap refusal: {}",
            error.0
        );
        let error = options(64)
            .validate(42)
            .expect_err("64 points at block 882 exceeds the work cap");
        assert!(error.0.contains("work estimate"), "{}", error.0);
        let small = PacOptions {
            harmonics: 5,
            ..options(64)
        };
        small.validate(3).expect("64 points at block 33 fits");
    }

    /// Biased diode detector (the `tests/hb.rs` shape) with a
    /// distinct zero-DC current probe at the output node.
    fn diode_detector_probe() -> Circuit {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "V1",
            input,
            ground,
            Waveform::Sine {
                offset: 1.0,
                amplitude: 0.3,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.diode("D1", output, ground, DiodeModel::default());
        circuit.resistor("R2", output, ground, 1_000.0);
        circuit.capacitor("C1", output, ground, 1.0e-7);
        circuit.current_source("IPROBE", output, ground, 0.0);
        circuit
    }

    /// Deterministic evaluation point for the FD gate, as a pattern
    /// value in a modest range (no RNG), mirroring `hb.rs` tests.
    fn pattern(index: usize) -> f64 {
        0.31 * (1.3 * index as f64 + 0.2).sin() + 0.07 * (0.7 * index as f64).cos()
    }

    #[test]
    fn pac_block_matrix_matches_time_domain_finite_differences() {
        // FD gate (mirror of the HB G0 pattern, band 1e-6 relative
        // with the |diff| / (1 + |fd|) scaling): the assembled PAC
        // block matrix against central finite differences of an
        // independently assembled sideband residual. The residual
        // here is built in the time domain — reconstruct the
        // complex sideband signal at the trajectory samples, apply
        // the per-sample J_m / C_m, extract sideband coefficients
        // by direct complex-exponential sums — so index or sign
        // errors in the convolution assembly (k-p direction, the
        // row-frequency displacement factor, the (a - j b)/2
        // convention) show up as FD mismatches. The residual is
        // linear in X (J_m/C_m are frozen at the trajectory), so
        // the FD is exact up to rounding; the 1e-6 band is the HB
        // G0 band carried over.
        let circuit = diode_detector_probe();
        let harmonics = 2usize;
        let options = HbOptions {
            period: 1.0e-3,
            harmonics,
            ..HbOptions::default()
        };
        let context = circuit.hb_context(&options).unwrap();
        let n = context.unknowns;
        let sample_count = 3 * (2 * harmonics + 1);
        // Deterministic trajectory point (not HB-converged, exactly
        // as the hb.rs G0 checks evaluate at a chosen point): the
        // diode voltage stays in ~(0.3, 0.8) V, inside the
        // exponential region where the cap-zero-Jacobian rule is
        // inactive and the conductance is the true derivative.
        let mut samples: Vec<Vec<f64>> = Vec::with_capacity(sample_count);
        for m in 0..sample_count {
            let theta = 2.0 * std::f64::consts::PI * m as f64 / sample_count as f64;
            let mut xm = vec![0.0; n];
            xm[0] = 1.0 + 0.3 * theta.sin();
            xm[1] = 0.55 + 0.12 * (theta - 0.5).sin();
            samples.push(xm);
        }
        let (j_tilde, c_tilde) =
            pac_conversion_coefficients(&circuit, &context, &samples, harmonics);
        let input_frequency = 1_125.0;
        let rhs_block = circuit.driven_rhs("IPROBE", Complex::real(1.0)).unwrap();
        let (matrix, rhs) = pac_block_system(
            &context,
            &j_tilde,
            &c_tilde,
            harmonics,
            input_frequency,
            &rhs_block,
        );
        let size = matrix.size();
        // Per-sample device terms along the trajectory.
        let sample_terms: Vec<(Matrix<f64>, Matrix<f64>)> = samples
            .iter()
            .map(|xm| {
                let (_, jm, cm, _, _) = sample_device_terms(&circuit, &context, xm);
                (jm, cm)
            })
            .collect();
        // Independent time-domain residual.
        let time_residual = |x: &[Complex]| -> Vec<Complex> {
            let omega_in = 2.0 * std::f64::consts::PI * input_frequency;
            let mut di = vec![vec![Complex::ZERO; n]; sample_count];
            let mut dq = vec![vec![Complex::ZERO; n]; sample_count];
            for m in 0..sample_count {
                let t = m as f64 * context.period / sample_count as f64;
                let mut dx = vec![Complex::ZERO; n];
                for (block_index, k) in (-(harmonics as i64)..=(harmonics as i64)).enumerate() {
                    let nu = omega_in + k as f64 * context.omega0;
                    let phasor = Complex::polar(1.0, nu * t);
                    for j in 0..n {
                        dx[j] = dx[j] + x[block_index * n + j] * phasor;
                    }
                }
                let (jm, cm) = &sample_terms[m];
                for i in 0..n {
                    let mut sum_i = Complex::ZERO;
                    let mut sum_q = Complex::ZERO;
                    for (j, dx_value) in dx.iter().enumerate() {
                        sum_i = sum_i + Complex::new(jm.get(i, j), 0.0) * *dx_value;
                        sum_q = sum_q + Complex::new(cm.get(i, j), 0.0) * *dx_value;
                    }
                    di[m][i] = sum_i;
                    dq[m][i] = sum_q;
                }
            }
            let mut residual = vec![Complex::ZERO; size];
            for (block_index, k) in (-(harmonics as i64)..=(harmonics as i64)).enumerate() {
                let nu = omega_in + k as f64 * context.omega0;
                for i in 0..n {
                    let mut coeff_i = Complex::ZERO;
                    let mut coeff_q = Complex::ZERO;
                    for m in 0..sample_count {
                        let t = m as f64 * context.period / sample_count as f64;
                        let unphasor = Complex::polar(1.0, -nu * t);
                        coeff_i = coeff_i + di[m][i] * unphasor;
                        coeff_q = coeff_q + dq[m][i] * unphasor;
                    }
                    let scale = Complex::real(1.0 / sample_count as f64);
                    let mut value = (Complex::new(0.0, nu) * coeff_q + coeff_i) * scale
                        - rhs[block_index * n + i];
                    for j in 0..n {
                        value = value
                            + Complex::new(
                                context.linear_g.get(i, j),
                                nu * context.linear_susc.get(i, j),
                            ) * x[block_index * n + j];
                    }
                    residual[block_index * n + i] = value;
                }
            }
            residual
        };
        // Evaluation point for X.
        let mut x0 = vec![Complex::ZERO; size];
        for (index, slot) in x0.iter_mut().enumerate() {
            let unknown = index % n;
            let scale = if unknown < context.voltage_unknowns {
                1.0
            } else {
                1.0e-3
            };
            *slot = Complex::new(scale * pattern(index), scale * pattern(index + 7));
        }
        // Direct residual agreement (assembly vs time domain).
        let direct = time_residual(&x0);
        let mut worst_direct = 0.0f64;
        for row in 0..size {
            let mut assembled = -rhs[row];
            for (column, value) in x0.iter().enumerate() {
                assembled = assembled + matrix.get(row, column) * *value;
            }
            worst_direct = worst_direct.max((direct[row] - assembled).magnitude());
        }
        println!("pac fd gate: direct residual agreement worst = {worst_direct:e}");
        assert!(
            worst_direct <= 1e-9,
            "time-domain and assembled residuals disagree by {worst_direct:e}"
        );
        // Central FD of the time-domain residual, real and
        // imaginary perturbations separately (d/dIm = j * column).
        let mut worst_rel = 0.0f64;
        let mut worst_abs = 0.0f64;
        for column in 0..size {
            for imaginary in [false, true] {
                let component = if imaginary {
                    x0[column].im
                } else {
                    x0[column].re
                };
                let eps = 1.0e-6 * component.abs().max(0.1);
                let mut plus = x0.clone();
                let mut minus = x0.clone();
                if imaginary {
                    plus[column].im += eps;
                    minus[column].im -= eps;
                } else {
                    plus[column].re += eps;
                    minus[column].re -= eps;
                }
                let residual_plus = time_residual(&plus);
                let residual_minus = time_residual(&minus);
                for row in 0..size {
                    let fd =
                        (residual_plus[row] - residual_minus[row]) / Complex::new(2.0 * eps, 0.0);
                    let analytic = matrix.get(row, column);
                    let analytic = if imaginary {
                        Complex::new(0.0, 1.0) * analytic
                    } else {
                        analytic
                    };
                    let difference = (analytic - fd).magnitude();
                    worst_abs = worst_abs.max(difference);
                    worst_rel = worst_rel.max(difference / (1.0 + fd.magnitude()));
                }
            }
        }
        println!("pac fd gate: worst_rel = {worst_rel:e}, worst_abs = {worst_abs:e}");
        assert!(worst_rel < 1e-6, "worst relative FD diff {worst_rel:e}");
    }

    /// Capacitance-bearing Level-1 stage with every MOSFET terminal
    /// on a non-ground node (source and bulk both on `bias`), so the
    /// stamped capacitance submatrix over the distinct terminal
    /// nodes keeps the model's row/column-sum identities (ground
    /// rows/columns are dropped by the stamp and would break them).
    fn charge_all_non_ground() -> Circuit {
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let bias = circuit.node("bias");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, 1.8);
        circuit.voltage_waveform(
            "VIN",
            input,
            ground,
            Waveform::Sine {
                offset: 1.0,
                amplitude: 0.05,
                frequency: 1.0e7,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("RD", vdd, output, 2_000.0);
        circuit.resistor("RB", bias, ground, 1_000.0);
        let model = MosfetModel {
            lambda: 0.02,
            ..MosfetModel::nmos(0.4, 2.0e-6)
        }
        .with_demo_capacitances();
        circuit.mosfet("M1", output, input, bias, bias, 1.0e-3, 1.0e-6, model);
        circuit
    }

    #[test]
    fn charge_tilde_terminal_row_sums_vanish() {
        // S3 identity gate: at every Fourier order q, the C~
        // submatrix over the device's distinct terminal nodes has
        // zero row sums (a common terminal-voltage shift leaves
        // every charge unchanged) and zero column sums
        // (sum_t Q_t == 0 identically). Both hold algebraically in
        // the model capacitance construction (see MosfetCharges);
        // the DFT is linear, so they carry to every C~_q. Band:
        // 1e-12 relative to the largest C~_q entry (rounding in
        // the model FD construction and the DFT sums).
        let circuit = charge_all_non_ground();
        let harmonics = 3usize;
        let options = HbOptions {
            period: 1.0e-7,
            harmonics,
            ..HbOptions::default()
        };
        let context = circuit.hb_context(&options).unwrap();
        assert!(context.has_charge, "fixture must be charge-bearing");
        let n = context.unknowns;
        // Node order: vdd(0), in(1), out(2), bias(3) in the unknown
        // vector (node index - 1).
        let sample_count = 21usize;
        let mut samples: Vec<Vec<f64>> = Vec::with_capacity(sample_count);
        for m in 0..sample_count {
            let theta = 2.0 * std::f64::consts::PI * m as f64 / sample_count as f64;
            let mut xm = vec![0.0; n];
            xm[0] = 1.8;
            xm[1] = 1.0 + 0.05 * theta.sin();
            xm[2] = 1.1 + 0.1 * (theta + 0.4).sin();
            xm[3] = 0.55 + 0.02 * theta.cos();
            samples.push(xm);
        }
        let (_, c_tilde) = pac_conversion_coefficients(&circuit, &context, &samples, harmonics);
        let terminals = [2usize, 1, 3]; // out, in, bias (unknown indices)
        // Normalised by the largest C~ entry over all orders (the
        // identities are per-sample; a per-order scale would
        // divide rounding from the large DC-order entries by a
        // decayed high-order entry and measure nothing).
        let global_scale = c_tilde
            .iter()
            .flat_map(|cq| (0..n).flat_map(move |i| (0..n).map(move |j| cq.get(i, j).magnitude())))
            .fold(0.0, f64::max);
        assert!(global_scale > 0.0, "fixture C~ must be nonzero");
        let mut worst_row_rel = 0.0f64;
        let mut worst_col_rel = 0.0f64;
        for cq in &c_tilde {
            for &row in &terminals {
                let row_sum: Complex = terminals
                    .iter()
                    .map(|&column| cq.get(row, column))
                    .fold(Complex::ZERO, |acc, value| acc + value);
                worst_row_rel = worst_row_rel.max(row_sum.magnitude() / global_scale);
            }
            for &column in &terminals {
                let column_sum: Complex = terminals
                    .iter()
                    .map(|&row| cq.get(row, column))
                    .fold(Complex::ZERO, |acc, value| acc + value);
                worst_col_rel = worst_col_rel.max(column_sum.magnitude() / global_scale);
            }
        }
        println!(
            "S3 C~ sums (global scale {global_scale:e}): worst row rel = {worst_row_rel:e}, \
             worst col rel = {worst_col_rel:e}"
        );
        // Row band 1e-12: the model construction telescopes each
        // row sum algebraically from the same FD derivatives.
        // Column band 1e-9 (derived, not widened to pass): the
        // column identity holds through the model's central FD of
        // the charges (step ~1e-6 * bias), which amplifies charge
        // rounding eps*Q by ~1/step ~ 1e6, i.e. ~1e-10 relative
        // is the FD noise floor for column sums.
        assert!(
            worst_row_rel <= 1e-12,
            "C~ terminal row sums {worst_row_rel:e} over 1e-12 relative"
        );
        assert!(
            worst_col_rel <= 1e-9,
            "C~ terminal column sums {worst_col_rel:e} over derived 1e-9 relative FD floor"
        );
    }

    /// Charge-bearing Level-1 common-source stage (the
    /// `tests/hb.rs` G3 fixture shape).
    fn charge_common_source() -> (Circuit, f64) {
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
                offset: 1.0,
                amplitude: 0.05,
                frequency: 1.0e7,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("RD", vdd, output, 2_000.0);
        circuit.capacitor("CL", output, ground, 5.0e-12);
        let model = MosfetModel {
            lambda: 0.02,
            ..MosfetModel::nmos(0.4, 2.0e-6)
        }
        .with_demo_capacitances();
        circuit.mosfet("M1", output, input, ground, ground, 1.0e-3, 1.0e-6, model);
        (circuit, 1.0e-7)
    }

    #[test]
    fn conversion_m_vs_2m_samples_change_is_small() {
        // S4 sampling gate (internal part): J~/C~ from the HB
        // trajectory at the standard M samples vs the same
        // trajectory reconstructed at 2M samples (trig polynomial
        // from the HB traces, evaluated on the denser grid). The
        // difference is the aliasing tail of the sampled device
        // functions; the asserted band is the spike's loosest
        // accuracy level (Liberal reltol 1e-3): if resampling the
        // trajectory moved the conversion by more than that, the
        // M = 3(2H+1) grid would dominate every other error.
        // Printed values record the actual margin.
        const BAND: f64 = 1.0e-3;
        let (circuit, period) = charge_common_source();
        let harmonics = 5usize;
        let options = HbOptions {
            period,
            harmonics,
            ..HbOptions::default()
        };
        let context = circuit.hb_context(&options).unwrap();
        let hb_solution = circuit
            .harmonic_balance(&options, AccuracyMode::Moderate)
            .unwrap();
        println!(
            "S4 Mv2M: hb newton={} residual={:e} tail={:e} samples={}",
            hb_solution.newton_iterations,
            hb_solution.residual_ratio,
            hb_solution.tail_ratio,
            hb_solution.samples_per_period
        );
        let node_names = circuit.node_names().to_vec();
        let n = context.unknowns;
        let samples_m = trajectory_samples(&node_names, &hb_solution, n);
        // Trig coefficients per node from the M traces (independent
        // DFT), evaluated at 2M grid points.
        let sample_count = hb_solution.samples_per_period;
        let mut node_coeffs: Vec<Vec<f64>> = Vec::new();
        for name in &node_names {
            let values = &hb_solution.trace(name).unwrap()[..sample_count];
            let mut coefficients = vec![values.iter().sum::<f64>() / sample_count as f64];
            for k in 1..=harmonics {
                let mut cos_sum = 0.0;
                let mut sin_sum = 0.0;
                for (index, value) in values.iter().enumerate() {
                    let theta = 2.0 * std::f64::consts::PI * index as f64 / sample_count as f64;
                    cos_sum += value * (k as f64 * theta).cos();
                    sin_sum += value * (k as f64 * theta).sin();
                }
                coefficients.push(2.0 * cos_sum / sample_count as f64);
                coefficients.push(2.0 * sin_sum / sample_count as f64);
            }
            node_coeffs.push(coefficients);
        }
        let dense_count = 2 * sample_count;
        let mut samples_2m: Vec<Vec<f64>> = Vec::with_capacity(dense_count);
        for m in 0..dense_count {
            let theta = 2.0 * std::f64::consts::PI * m as f64 / dense_count as f64;
            let mut xm = vec![0.0; n];
            for (node_index, coefficients) in node_coeffs.iter().enumerate().skip(1) {
                let mut value = coefficients[0];
                for k in 1..=harmonics {
                    value += coefficients[2 * k - 1] * (k as f64 * theta).cos();
                    value += coefficients[2 * k] * (k as f64 * theta).sin();
                }
                xm[node_index - 1] = value;
            }
            samples_2m.push(xm);
        }
        let (j_m, c_m) = pac_conversion_coefficients(&circuit, &context, &samples_m, harmonics);
        let (j_2m, c_2m) = pac_conversion_coefficients(&circuit, &context, &samples_2m, harmonics);
        let comparison = |a: &[Matrix<Complex>], b: &[Matrix<Complex>]| -> (f64, f64) {
            let mut scale = 0.0f64;
            let mut worst = 0.0f64;
            for (ma, mb) in a.iter().zip(b.iter()) {
                for i in 0..n {
                    for j in 0..n {
                        scale = scale.max(ma.get(i, j).magnitude());
                        worst = worst.max((ma.get(i, j) - mb.get(i, j)).magnitude());
                    }
                }
            }
            (worst, scale)
        };
        let (worst_j, scale_j) = comparison(&j_m, &j_2m);
        let (worst_c, scale_c) = comparison(&c_m, &c_2m);
        let rel_j = worst_j / scale_j;
        let rel_c = worst_c / scale_c;
        println!(
            "S4 Mv2M: J~ worst = {worst_j:e} at scale {scale_j:e} (rel {rel_j:e}); \
             C~ worst = {worst_c:e} at scale {scale_c:e} (rel {rel_c:e}); band {BAND:e}"
        );
        assert!(rel_j <= BAND, "J~ M-vs-2M relative change {rel_j:e}");
        assert!(rel_c <= BAND, "C~ M-vs-2M relative change {rel_c:e}");
    }

    /// PXF timing gate (X4, internal half): assembly vs
    /// `solve_complex` split on the diode fixture, printed with
    /// the extrapolation that chose the per-probe loop strategy
    /// (see the module docs). Debug-build numbers; no ratio is
    /// asserted (timing), only positivity/finiteness. Assembly
    /// is O(block^2) entry work, dense LU O(block^3), so
    /// solve/assembly grows ~linearly in block size and the
    /// assembly share at the 900 cap is extrapolated from the
    /// measured fixture ratio by that scaling (printed).
    #[test]
    fn pxf_assembly_vs_solve_timing_split_is_printed() {
        use std::time::Instant;
        let circuit = diode_detector_probe();
        for harmonics in [5usize, 10] {
            let options = HbOptions {
                period: 1.0e-3,
                harmonics,
                ..HbOptions::default()
            };
            let context = circuit.hb_context(&options).unwrap();
            let hb_solution = circuit
                .harmonic_balance(&options, crate::AccuracyMode::Liberal)
                .unwrap();
            let node_names = circuit.node_names().to_vec();
            let samples = trajectory_samples(&node_names, &hb_solution, context.unknowns);
            let (j_tilde, c_tilde) =
                pac_conversion_coefficients(&circuit, &context, &samples, harmonics);
            let rhs_block = circuit.driven_rhs("IPROBE", Complex::real(1.0)).unwrap();
            let block = (2 * harmonics + 1) * context.unknowns;
            // Assembly timing: pac_block_system only.
            let reps = 200usize;
            let started = Instant::now();
            let mut checksum = 0.0f64;
            for _ in 0..reps {
                let (matrix, _rhs) =
                    pac_block_system(&context, &j_tilde, &c_tilde, harmonics, 1_125.0, &rhs_block);
                checksum += matrix.get(0, 0).re;
            }
            let asm_total = started.elapsed().as_secs_f64();
            // Solve timing on a pre-assembled matrix.
            let (matrix, rhs) =
                pac_block_system(&context, &j_tilde, &c_tilde, harmonics, 1_125.0, &rhs_block);
            let started = Instant::now();
            for _ in 0..reps {
                let x = solve_complex(&matrix, &rhs).unwrap();
                checksum += x[0].re;
            }
            let solve_total = started.elapsed().as_secs_f64();
            // Residual-check timing (pac_weighted_ratio path per probe).
            let x = solve_complex(&matrix, &rhs).unwrap();
            let settings = crate::AccuracyMode::Liberal.settings();
            let started = Instant::now();
            let mut ratio_acc = 0.0f64;
            for _ in 0..reps {
                ratio_acc += pac_weighted_ratio(&matrix, &x, &rhs, &context, &settings);
            }
            let ratio_total = started.elapsed().as_secs_f64();
            let asm_per = asm_total / reps as f64;
            let solve_per = solve_total / reps as f64;
            let ratio_per = ratio_total / reps as f64;
            // Extrapolated assembly share at the 900 block cap
            // (arithmetic, debug numbers): solve/asm ~ block, so
            // (solve/asm) at 900 ~ (solve/asm) here * (900/block).
            let solve_over_asm_900 = (solve_per / asm_per) * (900.0 / block as f64);
            let asm_share_900 = 1.0 / (1.0 + solve_over_asm_900);
            println!(
                "PXF-X4 H={harmonics} block={block}: assembly per call = {asm_per:e}s, \
                 solve_complex per call = {solve_per:e}s, weighted-ratio per call = {ratio_per:e}s; \
                 asm/(asm+solve) = {:.4}, asm/(asm+solve+ratio) = {:.4}; \
                 extrapolated asm/(asm+solve) at block 900 = {asm_share_900:.4} \
                 (solve/asm grows ~block: {solve_over_asm_900:.1} at 900); \
                 checksum={checksum:e}, ratio_acc={ratio_acc:e}",
                asm_per / (asm_per + solve_per),
                asm_per / (asm_per + solve_per + ratio_per)
            );
            assert!(
                asm_per > 0.0 && solve_per > 0.0 && ratio_per > 0.0,
                "timing split must be positive (asm {asm_per:e}, solve {solve_per:e})"
            );
            assert!(
                asm_share_900.is_finite() && asm_share_900 > 0.0 && asm_share_900 < 1.0,
                "extrapolated 900-cap assembly share {asm_share_900:e}"
            );
        }
    }

    /// PXF work-cap accounting (X3, internal half): the budget is
    /// TOTAL work `probes * points * block^3 <= 2.0e9`. At block
    /// 882 (H=10, n=42), 882^3 = 686128968 per point, so
    /// 1 probe x 2 points (1372257936) and 2 probes x 1 point fit,
    /// while 1 x 3 (2058386904), 2 x 2 (2744515872), and 8 x 1
    /// (5489031744) are refused by name with the computed total.
    /// The admitted boundary cannot be run end-to-end here (it
    /// would need a block-882 HB), so it is pinned at `validate`,
    /// exactly like the PAC cap test above; the refusal side is
    /// also pinned through the public API in `tests/pxf.rs`.
    #[test]
    fn pxf_validate_enforces_probe_caps_and_total_work_budget() {
        let make = |probes: usize, points: usize, harmonics: usize| PxfOptions {
            period: 1.0e-3,
            harmonics,
            input_sources: (0..probes).map(|i| format!("P{i}")).collect(),
            input_frequencies: vec![900.0; points],
        };
        println!(
            "PXF-X3 arithmetic: 882^3 = {}; 1x2 = {}, 2x1 = {}, 1x3 = {}, \
             2x2 = {}, 8x1 = {}; budget = {PAC_MAX_WORK_UNITS}",
            882u128.pow(3),
            882u128.pow(3) * 2,
            882u128.pow(3) * 2,
            882u128.pow(3) * 3,
            882u128.pow(3) * 4,
            882u128.pow(3) * 8
        );
        // Admitted boundary neighbourhood at block 882 (n = 42).
        make(1, 2, 10)
            .validate(42)
            .expect("1 probe x 2 points fits");
        make(2, 1, 10)
            .validate(42)
            .expect("2 probes x 1 point fits");
        let error = make(1, 3, 10)
            .validate(42)
            .expect_err("1 probe x 3 points exceeds the total budget");
        assert!(error.0.contains("work estimate 2058386904"), "{}", error.0);
        let error = make(2, 2, 10)
            .validate(42)
            .expect_err("2 probes x 2 points exceeds the total budget");
        println!("PXF-X3 2x2 refusal: {}", error.0);
        assert!(error.0.contains("work estimate 2744515872"), "{}", error.0);
        assert!(error.0.contains("2 probes x 2 points"), "{}", error.0);
        let error = make(8, 1, 10)
            .validate(42)
            .expect_err("8 probes x 1 point exceeds the total budget");
        assert!(error.0.contains("work estimate 5489031744"), "{}", error.0);
        // Probe-count cap (small block, so only the cap can refuse).
        let error = make(9, 1, 5)
            .validate(3)
            .expect_err("9 probes exceeds the probe cap");
        assert!(error.0.contains("exceeds the cap 8"), "{}", error.0);
        make(8, 1, 5)
            .validate(3)
            .expect("8 probes at block 33 fits");
        // Empty list, blank entry, duplicate.
        let mut options = make(1, 1, 5);
        options.input_sources.clear();
        let error = options.validate(3).expect_err("empty probe list refused");
        assert!(error.0.contains("at least one probe"), "{}", error.0);
        let mut options = make(2, 1, 5);
        options.input_sources[1] = "  ".to_string();
        let error = options.validate(3).expect_err("blank probe entry refused");
        assert!(error.0.contains("input_sources[1]"), "{}", error.0);
        let mut options = make(2, 1, 5);
        options.input_sources[1] = "P0".to_string();
        let error = options.validate(3).expect_err("duplicate probe refused");
        assert!(error.0.contains("duplicate probe 'P0'"), "{}", error.0);
        assert!(error.0.contains("indices 0 and 1"), "{}", error.0);
        // Per-probe point cap still applies (65 points, tiny block).
        let error = make(1, 65, 5)
            .validate(3)
            .expect_err("65 points exceeds the per-probe point cap");
        assert!(error.0.contains("exceeds the cap 64"), "{}", error.0);
        make(1, 64, 5)
            .validate(3)
            .expect("64 points at block 33 fits");
        // DC crossing is checked per frequency for PXF as for PAC.
        let mut options = make(1, 1, 5);
        options.input_frequencies = vec![2_000.0];
        let error = options
            .validate(3)
            .expect_err("PXF DC-crossing frequency refused");
        assert!(
            error.0.contains("PXF input frequency") && error.0.contains("crosses DC"),
            "{}",
            error.0
        );
    }
}
