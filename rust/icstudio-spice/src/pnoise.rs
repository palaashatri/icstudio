//! Periodic noise (PNoise) analysis: output noise density about a
//! periodic steady-state trajectory, phase-0 spike, white plus
//! periodic flicker (POST convention, below), ADJOINT formulation.
//!
//! [`Circuit::periodic_noise`] linearizes the circuit about the
//! single-tone HB trajectory exactly as PAC does
//! ([`crate::pac`]); [`Circuit::periodic_noise_with_trajectory`]
//! with [`PacTrajectory::Pss`] instead linearizes about a driven-PSS
//! shooting trajectory. Both reuse the PAC trajectory/context
//! machinery and the PAC block matrix `A(f)` (see
//! `pac_block_matrix`) unchanged, the HB budgets, the
//! sine-only HB source rules on the HB path, and the Verilog-A
//! rejection inherited through the trajectory. No simulate/CLI/
//! MCP/GUI surface is added by this spike, and there is no
//! `Analysis::Pnoise` variant.
//!
//! ## Formulation and conventions (normative for this spike)
//!
//! Let `x0(t)` be the large-signal trajectory (HB samples at
//! `M = 3 * (2H + 1)`, endpoint dropped, or PSS samples exactly as
//! in PAC), and let `J(t)`, `C(t)` be the per-sample device terms
//! of `sample_device_terms` with complex Fourier
//! coefficients `J~_q`, `C~_q`, `q = -2H..=2H`, in the PAC
//! convention (`F~_0 = a_0`, `F~_q = (a_q - j b_q)/2` for `q > 0`,
//! `F~_-q = conj(F~_q)` for a real series
//! `F0 + sum_k (a_k cos k*theta + b_k sin k*theta)`).
//!
//! For a small signal the PAC sideband phasors `X_k` at
//! `nu_k = w_in + k*w0`, `k = -H..=H`, satisfy `A X = B` with
//!
//! ```text
//! A[k,p] = delta_kp * L(w_in + k*w0) + J~_{k-p} + j*(w_in + k*w0) * C~_{k-p}
//! ```
//!
//! exactly as in [`crate::pac`] (row displacement frequency, `L`
//! including the `GMIN` shunt from the HB context).
//!
//! ### Noise model
//!
//! Every included device carries an independent white current
//! source in parallel with the device (the [`crate::noise`]
//! stamp: `from` node `+1`, `to` node `-1` on the right-hand
//! side), whose instantaneous one-sided intensity is periodic:
//! `s_i(t)` in A^2/Hz, one-sided. In correlation terms
//! `E[n_i(t) n_i(t')] = (s_i(t)/2) * delta(t - t')` -- the
//! factor `1/2` is the two-sided density of a one-sided
//! intensity `s_i`, matching the OP [`crate::noise`] densities
//! (`4 k T / R`, `4 k T gamma gm`, one-sided).
//!
//! Intensities are sampled per trajectory sample by the parallel
//! seam `sample_noise_intensities` (resistor
//! `4 k T / R`; Level-1 MOSFET `4 k T gamma gm(t)` via the
//! at-temperature evaluator at the context temperature; BSIM4
//! `4 k T gamma gm(t)` via the temperature-adjusted card; diode
//! `2 q |Id(t)| + 4 k T gd(t)` via the at-temperature evaluator,
//! sharing the OP-noise formula; `T` is
//! the HB context temperature and `gamma` is the global
//! [`NoiseParameters::gamma`]). Their complex Fourier
//! coefficients `S~_{i,q}`, `q = -2H..=2H`, are computed with the
//! same `DftTables`/complex-coefficient machinery as `J~`/`C~`
//! (`S~_{i,-q} = conj(S~_{i,q})`, `S~_{i,0}` real and equal to the
//! sample average of `s_i`).
//!
//! ### Adjoint transfers
//!
//! For one output frequency `f` (sideband block `0`), assemble
//! `A = A(f)` once, form `A^H` (conjugate transpose), and solve
//!
//! ```text
//! A^H y = e_{block 0, output-node unknown}
//! ```
//!
//! exactly once (`solve_complex`; there is no per-source solve and
//! no source multiplier anywhere in the cost -- see "Cost" below).
//! Writing `(A^-1)_{0out, r}` for the entry mapping right-hand
//! side position `r` to the output-node unknown of block `0`,
//! `y_r = conj((A^-1)_{0out, r})`, i.e.
//!
//! ```text
//! T_{i,m} = conj(y_{m, from_i}) - conj(y_{m, to_i})
//!          = (A^-1)_{0out, m*from_i} - (A^-1)_{0out, m*to_i}
//! ```
//!
//! is the FORWARD transfer from a unit complex-exponential noise
//! current injected from `from_i` to `to_i` at the signed
//! sideband frequency `nu_m = w + m*w0` (block `m`) to the output
//! at `w`. The `-` on the `to` term is the [`crate::noise`] stamp
//! sign (`to` receives `-1`); ground terms are dropped (ground
//! has no unknown and reads zero, mirroring `node_value` in
//! [`crate::noise`]). The adjoint sign/conjugation is pinned by
//! the G0 gate in this module's tests (adjoint `T` against direct
//! forward solves at every signed block `m`, including blocks
//! whose `nu_m` is negative), not assumed. A ground output node
//! has no unknown: the adjoint right-hand side is then zero, all
//! transfers vanish, and the density is identically zero (the
//! [`crate::noise`] `node_value` ground convention).
//!
//! ### Densities (diag and full)
//!
//! A noise component at signed frequency `nu_m` reaches the
//! output at `w` with transfer `T_{i,m}` above. Signed negative
//! frequencies are ordinary blocks of this sum -- they are the
//! negative-frequency half of the real noise spectrum in the
//! signed-frequency representation, NOT folded copies of positive
//! blocks (folding them in again as conjugates would double
//! count; the LTI gate G1b pins this: there `T_{i,m} = 0` for
//! `m != 0` and the result must reproduce OP noise exactly).
//!
//! Cyclostationarity correlates the noise components at `nu_m`
//! and `nu_{m'}` in proportion to the intensity coefficient at
//! their separation. Concretely, integrating
//! `E[N(nu) conj(N(nu'))] = (1/2) * integral s(t)
//! e^{-j2pi(nu-nu')t} dt` picks out `S~_{i, m-m'}` when
//! `nu - nu' = (m - m') f0`, and converting the resulting
//! two-sided density at the positive output frequency to the
//! one-sided density (factor 2) gives, per source `i`:
//!
//! ```text
//! diag:  S_i(f) = sum_m |T_{i,m}|^2 * S~_{i,0}
//! full:  S_i(f) = sum_{m,m'} T_{i,m} * conj(T_{i,m'}) * S~_{i, m-m'}
//! ```
//!
//! with S~ index `m - m'` in `-2H..=2H` (this index order is the
//! derivation above; swapping it conjugates the cross terms and
//! is a different, wrong density whenever `S~_{i,q}` is complex).
//! The total output density is `S_out(f) = sum_i S_i(f)` in
//! V^2/Hz. Both densities are always returned (`output_density`
//! is the full mode; `diagonal_density` drops every `m != m'`
//! cross term), together with
//! `cross_term_fraction = (full - diag) / full` per frequency
//! (`0` where `full == 0`) and its maximum. Which density a
//! surface defaults to is an integrator decision: the spike
//! returns both plus the fraction, and the WG evidence in
//! `tests/pnoise.rs` is the input to that decision -- the core
//! itself enables neither as a silent default beyond naming
//! `output_density` the full mode. That WG evidence (recorded
//! with the spike) discriminates in favour of FULL: on the
//! switching source-degenerated fixture, where the
//! MOSFET-only diagonal prediction is ~2.86x the full one, the
//! transient Welch CI contains the full prediction (within
//! ~3% of its centre) and excludes the diagonal by more than a
//! factor of two beyond the interval end -- i.e. cross terms
//! are real and the `S~_{m-m'}` index order above is the one
//! the time-domain physics reproduces.
//!
//! Sanity anchor: for a constant intensity (`S~_{i,q} = 0` for
//! `q != 0`) and an LTI circuit both formulas collapse to
//! `|Z_i(f)|^2 S~_{i,0}` with `Z_i(f) = T_{i,0}`, i.e. OP
//! [`Circuit::noise`] -- gates G1a/G1b pin exactly this limit.
//!
//! ### Flicker (POST convention, normative)
//!
//! Periodic flicker noise uses the POST (shape-then-modulate /
//! sensitivity-modulation) convention, which is THE engine
//! definition here (integrator stipulation following the
//! feasibility investigation). Generative definition: the flicker
//! current of source `i` is
//!
//! ```text
//! n_i(t) = a_i(t) * y_i(t),
//! ```
//!
//! where `y_i` is a stationary process with one-sided PSD
//! `1/|xi|` (two-sided `1/(2|xi|)`), `a_i(t) = sqrt(s_i(t))`, and
//! `s_i(t) = KF * |Id_i(t)|^AF / (Cox_i * L_i^2)` is the periodic
//! flicker numerator along the trajectory (the Level-1 `Cox` is
//! the global [`NoiseParameters::oxide_capacitance`] and `L` the
//! element length, the OP-noise precedent; a BSIM4 device uses its
//! temperature-adjusted card `oxide_capacitance()`/`length`;
//! resistor and diode flicker numerators are identically `0`).
//! Let `a~_{i,q}`, `q = -2H..=2H`, be the complex Fourier
//! coefficients of `a_i(t)` in the PAC convention (same
//! `DftTables`/`complex_coefficients` machinery as `S~`), and
//! `nu_r = f + r*f0`. Modulation convolves: the stationary
//! component of `y_i` at `nu_r` is shifted by `q*f0` to sideband
//! `m = r + q`, so at output frequency `f` the component arriving
//! via `nu_r` carries transfer/convolution weight
//! `U_{i,r} = sum_m T_{i,m} * a~_{i,m-r}`. Distinct `r` are
//! distinct (uncorrelated) stationary frequencies of `y_i`, so
//! powers add and the one-sided flicker density at `f` is
//!
//! ```text
//! S_POST,i(f) = sum_r |U_{i,r}|^2 / |nu_r|,   r = -H..=H,
//! ```
//!
//! the `|r| <= H` truncation being the same block truncation as
//! the transfers (the `a~` stream itself is kept to
//! `q = -2H..=2H`, exactly what `m - r` ranges over). Sources are
//! independent, so totals add: `full = white_full + sum_i
//! S_POST,i` and the reported `output_density` is that total.
//! Sanity anchor: constant `a_i` (`a~_{i,q} = 0` for `q != 0`) and
//! an LTI circuit (`T_{i,m} = 0` for `m != 0`) leave only `r = 0`:
//! `|T_{i,0}|^2 * a_i^2 / f = |Z_i(f)|^2 * s_i / f`, the OP-noise
//! flicker density -- gates F1/F2 pin exactly this limit with
//! flicker on.
//!
//! There is no per-`m` diagonal decomposition inside the POST sum
//! (`U_{i,r}` already mixes every `m`), so the reported diagonal
//! is the following explicitly DIAGNOSTIC decomposition, not a
//! physical mode: `diagonal_density = white_diag +
//! flicker_diag_POST` with
//!
//! ```text
//! flicker_diag_POST,i(f) =
//!   sum_r |T_{i,r}|^2 * |a~_{i,0}|^2 / |nu_r|,   r = -H..=H,
//! ```
//!
//! i.e. the POST kernel restricted to the `m = r` terms of
//! `U_{i,r}` (`U^diag_{i,r} = T_{i,r} a~_{i,0}`; note `a~_{i,0}` is
//! the time mean of `sqrt(s_i)`, so `|a~_{i,0}|^2` is the square of
//! that mean, not the mean of `s_i`). `cross_term_fraction =
//! (full - diag) / full` is taken on the totals above.
//!
//! Convention ambiguity (honest note): a rival PRE-family
//! convention (modulate-then-shape, treating the flicker source
//! as already shaped by the time-varying operating point -- the
//! `GM0` rival of the feasibility investigation) is a different
//! definition and gives materially different numbers on a
//! switching fixture: the investigation quantified the
//! POST-vs-GM0 ratio there at `0.23..2.88` (at `AF = 1`), an
//! O(1)-factor ambiguity that POST-vs-PRE choice cannot reduce.
//! POST is used here by stipulation as the engine definition;
//! results under the rival convention are not interchangeable
//! with these.
//!
//! `KF == 0` makes every `s_i(t)` (hence every `a~_{i,q}` and
//! both flicker contributions) identically `0.0`, so the legacy
//! thermal-only densities are reproduced bit-for-bit (regression
//! gate in `tests/pnoise.rs`). `AF < 0` with `KF > 0` is refused
//! by name in [`PnoiseOptions::validate`]: `|Id|^AF` is singular at
//! the `Id = 0` crossings every switching trajectory makes (the
//! same latent issue exists on the OP path, where it is flagged
//! here but not fixed -- `AF < 0` with `KF == 0` stays admitted
//! and is the exact legacy flicker-off behaviour).
//!
//! ### Positivity
//!
//! The full density is a true power density and must not be
//! negative. A negative value beyond a rounding band --
//! `1e-12` times the absolute-term scale
//! `sum_i sum_{m,m'} |T_{i,m} T_{i,m'} S~_{i,m-m'}|` of the same
//! sum -- is a named error (an index/conjugation defect or a
//! negative-intensity device, never a value to clamp). A
//! negative inside that band is rounding noise around a true
//! zero and is reported as `0.0`; material negatives are never
//! clamped. The diagonal density is a sum of white
//! `|T|^2 S~_{i,0}` terms plus the POST-diagonal
//! `sum_r |T_{i,r}|^2 |a~_{i,0}|^2 / |nu_r|` terms (`>= 0`
//! whenever the averaged intensities are) and gets the same
//! beyond-band named-error treatment. The flicker POST terms are
//! Gram sums (`sum_r |U_{i,r}|^2 / |nu_r| >= 0`) by construction,
//! so the gate applies to the totals (white + flicker): a
//! material negative total is still a named error, never a
//! clamp -- POST itself should never trigger it, and if it does
//! that is a bug to report, not a value to clamp. The rounding
//! band scale includes the positive flicker terms.
//!
//! ### Acceptance
//!
//! The adjoint solve is gated each frequency by the PAC weighted
//! residual ratio on `A^H y = e` (same row-scale formula, `tol`
//! by unknown kind), at most one, else a named error: `<= 1`
//! here means the adjoint LU residual is at direct-solve rounding
//! level, exactly as PAC gates its forward solves. The sideband
//! tail ratio of the ADJOINT solution `y` (extreme blocks
//! `k = +/-H` against the PAC tail formula) is reported only,
//! following the PAC precedent that the tail does not
//! discriminate accuracy at spike fixtures (see [`crate::pac`]).
//!
//! ## Scope and named rejections
//!
//! White noise (resistor/MOSFET thermal, diode shot+thermal) plus
//! MOSFET flicker under the POST convention above, driven by
//! [`NoiseParameters::flicker_kf`]/[`NoiseParameters::flicker_af`]
//! and (Level-1) [`NoiseParameters::oxide_capacitance`];
//! `KF == 0` disables flicker exactly (legacy thermal-only
//! behaviour, bit-identical). `NoiseParameters::temperature_k` is
//! validated but superseded by the HB context temperature for
//! every `4 k T` prefactor (see `sample_noise_intensities`); the
//! flicker numerator carries no `T` prefactor. Included source
//! classes: resistors, Level-1 MOSFETs, BSIM4-subset MOSFETs
//! (thermal, plus flicker when `KF > 0`), Shockley diodes
//! (shot+thermal, no flicker modeled). Excluded BY
//! NAME classes: capacitors, inductors, and
//! Verilog-A instances are noiseless here exactly as in
//! [`crate::noise`]; independent voltage/current sources are
//! drives, not noise-source candidates, and appear in neither
//! metadata list. The solution carries the included/excluded
//! element names, their counts, and the source-class names
//! actually present (first-appearance order).
//!
//! Validation mirrors `PacOptions::validate`: the
//! shared HB caps via `HbOptions::validate` (period, harmonics,
//! block `<= 900`), a required non-blank `output_node` (no
//! default in this spike core -- surfaces default later), at most
//! 64 output frequencies, each finite and positive and clear of
//! every DC crossing `f + k*f0 = 0`, `|k| <= H` (the PAC helper,
//! generalized with the label `"PNoise"`; PAC's own error strings
//! are byte-identical). An unknown `output_node` is refused by
//! name, listing the nodes, before any trajectory work.
//! Everything HB/PSS-trajectory rejection inherits by name
//! through the trajectory (sine-only LO on the HB path, no
//! autonomous circuit, no Verilog-A, and the PSS rules on the PSS
//! path), exactly as PAC inherits it.
//!
//! ## Cost
//!
//! One adjoint LU per output frequency, independent of the noise
//! source count: `points * block^3 <= 2e9` with NO source
//! multiplier (contrast PXF's total-work cap). Per frequency the
//! extra work against one PAC point is one matrix assembly
//! (shared formula) plus one conjugate-transpose copy and one
//! `O(block^2)` residual check -- the same order as PAC's own
//! assembly/residual split measured in [`crate::pac`], so the
//! spike expects no material (>2x) per-point cost increase; the
//! transpose is `O(block^2)` against the `O(block^3)` LU. The
//! trajectory and `J~`/`C~` conversion coefficients are computed
//! once and shared by all frequencies, exactly as PAC shares
//! them across its points.

use crate::{
    AccuracyMode, Circuit, Complex, Element, HbOptions, NoiseParameters, PacTrajectory, SimError,
    hb::{DftTables, HbContext, dft_from_samples, sample_noise_intensities},
    invalid,
    linalg::{Matrix, solve_complex},
    pac::{
        PAC_MAX_INPUT_POINTS, PAC_MAX_WORK_UNITS, complex_coefficients, pac_block_matrix,
        pac_conversion_coefficients, pac_tail_ratio, pac_weighted_ratio,
        validate_input_frequency_values,
    },
};

/// Options for [`Circuit::periodic_noise`].
#[derive(Debug, Clone, PartialEq)]
pub struct PnoiseOptions {
    /// LO period in seconds (the trajectory period); `f0 =
    /// 1/period` is the sideband spacing. On the HB trajectory every
    /// sine source must have frequency `1/period` (the inherited HB
    /// rule); on the PSS trajectory the period must instead be an
    /// integer multiple of every periodic source fundamental (the
    /// PSS rule).
    pub period: f64,
    /// Number of retained sidebands each way, `H` in `1..=10` (the
    /// shared HB cap `(2H + 1) * n <= 900` applies).
    pub harmonics: usize,
    /// Named output node whose noise density is reported.
    /// Required: there is no default output node in this spike
    /// core (surfaces may default later). The ground node `"0"`
    /// is accepted and yields an identically zero density.
    pub output_node: String,
    /// Output frequencies in Hz, at most
    /// 64 and within the graded work
    /// cap `points * block^3 <=` 2,000,000,000 (no source
    /// multiplier -- the adjoint solve is once per frequency), each
    /// finite and positive and clear of every DC crossing
    /// `f + k*f0 = 0`, `|k| <= H`.
    pub output_frequencies: Vec<f64>,
    /// Noise-model parameters: `gamma` drives the white MOSFET
    /// term, `flicker_kf`/`flicker_af`/`oxide_capacitance` drive
    /// the POST flicker term (`KF == 0` disables flicker exactly,
    /// the legacy thermal-only behaviour; `AF < 0` with `KF > 0`
    /// is refused by name), and `temperature_k` is validated but
    /// superseded by the HB context temperature for the `4 k T`
    /// prefactors -- see the module docs.
    pub noise: NoiseParameters,
}

impl PnoiseOptions {
    /// Validates the options against the circuit unknown count `n`:
    /// the required output node, the shared HB caps (period,
    /// harmonics, block size) via `HbOptions::validate`, the
    /// noise parameters, then the PNoise-specific frequency and
    /// work rules (mirroring `PacOptions::validate`;
    /// work has NO source multiplier because the adjoint solve is
    /// once per frequency).
    pub(crate) fn validate(&self, unknowns: usize) -> Result<(), SimError> {
        if self.output_node.trim().is_empty() {
            return Err(invalid(
                "PNoise output_node is required (there is no default output node \
                 in this spike): name the node whose noise density to report",
            ));
        }
        let hb = HbOptions {
            period: self.period,
            harmonics: self.harmonics,
            ..HbOptions::default()
        };
        hb.validate(unknowns)?;
        self.noise.validate()?;
        // PNoise-specific flicker guard (module docs): with
        // KF > 0 the POST numerator KF*|Id|^AF is singular at
        // Id = 0 crossings when AF < 0. NoiseParameters itself
        // admits any finite AF (the OP latent issue, flagged not
        // fixed); KF == 0 keeps AF < 0 admitted (legacy off).
        if self.noise.flicker_kf > 0.0 && self.noise.flicker_af < 0.0 {
            return Err(invalid(format!(
                "PNoise flicker AF is negative ({}) with KF > 0 ({}): the POST \
                 flicker numerator KF*|Id|^AF is singular at Id = 0 crossings \
                 on a periodic trajectory; refusing AF < 0 with KF > 0 in \
                 PNoise (set KF = 0 for the flicker-off legacy behaviour, or \
                 use AF >= 0)",
                self.noise.flicker_af, self.noise.flicker_kf
            )));
        }
        if self.output_frequencies.is_empty() {
            return Err(invalid(
                "PNoise output_frequencies must contain at least one frequency (Hz)",
            ));
        }
        if self.output_frequencies.len() > PAC_MAX_INPUT_POINTS {
            return Err(invalid(format!(
                "PNoise output point count {} exceeds the cap {}: each point solves \
                 one adjoint dense complex block system of size (2H+1)*n by LU \
                 (cost ~ ((2H+1)*n)^3, independent of the noise-source count), \
                 so the sweep length is capped separately from the block-size \
                 cap; reduce the number of output frequencies",
                self.output_frequencies.len(),
                PAC_MAX_INPUT_POINTS
            )));
        }
        let block = (2 * self.harmonics + 1) as u64 * unknowns as u64;
        let work = (block as u128).pow(3) * self.output_frequencies.len() as u128;
        if work > PAC_MAX_WORK_UNITS as u128 {
            return Err(invalid(format!(
                "PNoise work estimate {work} block^3-units ({} points x block \
                 {block}^3) exceeds the cap {PAC_MAX_WORK_UNITS}: each point \
                 solves one adjoint dense complex block system by LU regardless \
                 of the noise-source count (no source multiplier), so reduce \
                 the harmonic count, the output-point count, or the circuit size",
                self.output_frequencies.len()
            )));
        }
        validate_input_frequency_values(
            "PNoise",
            self.period,
            self.harmonics,
            &self.output_frequencies,
        )?;
        Ok(())
    }
}

/// Result of a [`Circuit::periodic_noise`] run.
///
/// `frequencies` echoes `output_frequencies`; `output_density`
/// is the FULL-mode one-sided density in V^2/Hz at `output_node`
/// (all cross terms, see the module docs), `diagonal_density`
/// the same with every `m != m'` cross term dropped, and
/// `cross_term_fraction[f] = (full - diag) / full` at each
/// frequency (`0` where `full == 0`), with
/// `cross_term_fraction_max` its maximum over frequencies.
/// `residual_ratio` is the worst adjoint weighted residual ratio
/// over frequencies (gated `<= 1` in the run); `tail_ratio` is
/// the worst reported-only adjoint-solution tail ratio (the PAC
/// precedent; reinterpreted onto the adjoint solution `y`, see
/// the module docs).
///
/// Metadata: `included_sources`/`excluded_sources` are the
/// element names of the included noise classes --
/// resistors, Level-1 MOSFETs, BSIM4-subset MOSFETs, Shockley
/// diodes (shot+thermal) -- and of
/// the excluded-by-name classes -- capacitors,
/// inductors, Verilog-A instances -- in element order;
/// `*_source_count` are their lengths and
/// `*_source_classes` the class names actually present, in
/// first-appearance order (a class with no instance in the
/// circuit is absent from its list; the excluded classes are
/// noiseless whether present or not, see the module docs).
/// MOSFET class names read `Level-1 MOSFET thermal` /
/// `BSIM4 MOSFET thermal` at `KF == 0` and
/// `Level-1 MOSFET thermal+flicker` /
/// `BSIM4 MOSFET thermal+flicker` when `KF > 0`; resistor and
/// diode class names are `resistor thermal` /
/// `diode shot+thermal` regardless. Independent sources are
/// drives and appear in
/// neither list.
///
/// The `hb_*` fields describe the trajectory that was
/// linearized about, with the PAC reinterpretation: on the HB
/// path they are the HB counters; on the PSS path
/// `hb_newton_iterations` holds the PSS shooting iterations,
/// `hb_residual_ratio` the PSS shooting residual ratio, and
/// `hb_tail_ratio` is `0.0`. `trajectory`,
/// `trajectory_phase_time` (0 for HB, the PSS `t_phase`
/// otherwise), and `pss_period_evaluations` (0 for HB) record
/// the trajectory choice explicitly, mirroring [`crate::PacSolution`].
#[derive(Debug, Clone, PartialEq)]
pub struct PnoiseSolution {
    pub frequencies: Vec<f64>,
    pub output_density: Vec<f64>,
    pub diagonal_density: Vec<f64>,
    pub cross_term_fraction: Vec<f64>,
    pub cross_term_fraction_max: f64,
    pub output_node: String,
    pub period: f64,
    pub harmonics: usize,
    pub samples_per_period: usize,
    pub residual_ratio: f64,
    pub tail_ratio: f64,
    pub included_sources: Vec<String>,
    pub excluded_sources: Vec<String>,
    pub included_source_count: usize,
    pub excluded_source_count: usize,
    pub included_source_classes: Vec<String>,
    pub excluded_source_classes: Vec<String>,
    pub hb_newton_iterations: usize,
    pub hb_residual_ratio: f64,
    pub hb_tail_ratio: f64,
    pub trajectory: PacTrajectory,
    pub trajectory_phase_time: f64,
    pub pss_period_evaluations: usize,
}

impl PnoiseSolution {
    /// Log-trapezoidal integral of `output_density` over
    /// `frequencies` (V^2), the [`crate::noise`]
    /// `integral S df = integral S f d(ln f)` formula. A single
    /// frequency integrates to zero.
    pub fn integrate(&self) -> f64 {
        let mut total = 0.0;
        for index in 1..self.frequencies.len().min(self.output_density.len()) {
            let (f0, f1) = (self.frequencies[index - 1], self.frequencies[index]);
            if f1 > f0 {
                total += 0.5
                    * (self.output_density[index - 1] * f0 + self.output_density[index] * f1)
                    * (f1 / f0).ln();
            }
        }
        total
    }
}

/// Included/excluded noise-source metadata (names, counts derived
/// from the name lists by the caller, class names present in
/// first-appearance order). See [`PnoiseSolution`]. MOSFET class
/// names carry `thermal+flicker` exactly when flicker is active
/// (`KF > 0`) and a MOSFET class is present; at `KF == 0` they
/// keep the legacy `thermal` strings (existing tests assert
/// those verbatim). Resistor/diode classes never change (their
/// flicker numerator is identically zero).
fn source_metadata(
    circuit: &Circuit,
    flicker_active: bool,
) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>) {
    let mut included_sources = Vec::new();
    let mut included_classes: Vec<String> = Vec::new();
    let mut excluded_sources = Vec::new();
    let mut excluded_classes: Vec<String> = Vec::new();
    let note_class = |classes: &mut Vec<String>, class: &str| {
        if !classes.iter().any(|present| present == class) {
            classes.push(class.to_string());
        }
    };
    for element in circuit.elements() {
        let (name, included, class) = match element {
            Element::Resistor { name, .. } => (name.clone(), true, "resistor thermal"),
            Element::Mosfet { name, .. } => (
                name.clone(),
                true,
                if flicker_active {
                    "Level-1 MOSFET thermal+flicker"
                } else {
                    "Level-1 MOSFET thermal"
                },
            ),
            Element::Bsim4Mosfet { name, .. } => (
                name.clone(),
                true,
                if flicker_active {
                    "BSIM4 MOSFET thermal+flicker"
                } else {
                    "BSIM4 MOSFET thermal"
                },
            ),
            Element::Diode { name, .. } => (name.clone(), true, "diode shot+thermal"),
            Element::Capacitor { name, .. } => (name.clone(), false, "capacitor"),
            Element::Inductor { name, .. } => (name.clone(), false, "inductor"),
            Element::VerilogA { name, .. } => (name.clone(), false, "Verilog-A"),
            // Independent sources are drives, not noise-source
            // candidates: neither list (module docs).
            Element::VoltageSource { .. } | Element::CurrentSource { .. } => continue,
        };
        if included {
            included_sources.push(name);
            note_class(&mut included_classes, class);
        } else {
            excluded_sources.push(name);
            note_class(&mut excluded_classes, class);
        }
    }
    (
        included_sources,
        included_classes,
        excluded_sources,
        excluded_classes,
    )
}

/// Per-source `(from, to)` terminals plus the `S~_{i,q}` white
/// coefficient rows and the `a~_{i,q}` flicker-modulation
/// coefficient rows (both indexed by `q + 2H`).
type IntensityTilde = (Vec<(usize, usize)>, Vec<Vec<Complex>>, Vec<Vec<Complex>>);

/// Complex Fourier coefficients `S~_{i,q}`, `q = -2H..=2H`, of the
/// per-source white intensities along `samples`, the coefficients
/// `a~_{i,q}` of the flicker modulation streams
/// `a_i(t) = sqrt(flicker_t)` sampled at the same points, plus the
/// per-source `(from, to)` terminals. Uses the PAC machinery
/// (`DftTables::new(sample_count, 2H)` +
/// `dft_from_samples` + `complex_coefficients`, the same helpers
/// as `J~`/`C~`) for both streams. Source order is the
/// `sample_noise_intensities` element order, verified
/// stable (same count and terminals) at every sample by name.
/// At `KF == 0` every `flicker_t` is `0.0`, so the `a~` stream is
/// exactly zero and the flicker contributions below add exact
/// `0.0`s (the bit-identical legacy regression gate).
fn intensity_tilde_coefficients(
    circuit: &Circuit,
    context: &HbContext,
    samples: &[Vec<f64>],
    harmonics: usize,
    noise: &NoiseParameters,
) -> Result<IntensityTilde, SimError> {
    let first = samples
        .first()
        .ok_or_else(|| invalid("PNoise intensity sampling needs at least one trajectory sample"))?;
    let terminals: Vec<(usize, usize)> = sample_noise_intensities(circuit, context, first, noise)
        .iter()
        .map(|intensity| (intensity.from, intensity.to))
        .collect();
    let source_count = terminals.len();
    let sample_count = samples.len();
    let mut flat = vec![0.0; sample_count * source_count];
    let mut flat_a = vec![0.0; sample_count * source_count];
    for (m, xm) in samples.iter().enumerate() {
        let intensities = sample_noise_intensities(circuit, context, xm, noise);
        if intensities.len() != source_count {
            return Err(invalid(format!(
                "PNoise intensity source count changed between samples \
                 ({source_count} at sample 0, {} at sample {m}): the intensity \
                 seam must return the same included sources at every sample",
                intensities.len()
            )));
        }
        for (i, intensity) in intensities.iter().enumerate() {
            if (intensity.from, intensity.to) != terminals[i] {
                return Err(invalid(format!(
                    "PNoise intensity source {i} terminals changed between samples \
                     ({}->{} at sample 0, {}->{} at sample {m})",
                    terminals[i].0, terminals[i].1, intensity.from, intensity.to
                )));
            }
            if !intensity.white_t.is_finite() {
                return Err(invalid(format!(
                    "PNoise intensity of source {} ({}->{}) at sample {m} is not \
                     finite: {}",
                    i, intensity.from, intensity.to, intensity.white_t
                )));
            }
            if !intensity.flicker_t.is_finite() || intensity.flicker_t < 0.0 {
                return Err(invalid(format!(
                    "PNoise flicker intensity of source {} ({}->{}) at sample {m} \
                     is not finite and non-negative: {} (sqrt(s(t)) would be \
                     undefined; check KF/AF and the device operating point)",
                    i, intensity.from, intensity.to, intensity.flicker_t
                )));
            }
            flat[m * source_count + i] = intensity.white_t;
            flat_a[m * source_count + i] = intensity.flicker_t.sqrt();
        }
    }
    let max_q = 2 * harmonics;
    let tables = DftTables::new(sample_count, max_q);
    let real = dft_from_samples(&flat, max_q, source_count, &tables);
    let complex_flat = complex_coefficients(&real, max_q, source_count);
    let real_a = dft_from_samples(&flat_a, max_q, source_count, &tables);
    let complex_flat_a = complex_coefficients(&real_a, max_q, source_count);
    // Per source: coefficients indexed by q + 2H, q = -2H..=2H.
    let rows = |complex_flat: &[Complex]| -> Vec<Vec<Complex>> {
        (0..source_count)
            .map(|i| {
                (0..2 * max_q + 1)
                    .map(|block| complex_flat[block * source_count + i])
                    .collect()
            })
            .collect()
    };
    Ok((terminals, rows(&complex_flat), rows(&complex_flat_a)))
}

/// POST flicker kernel for one source (module docs): with
/// transfers `T_{i,m}` indexed by block `m + H` (`m = -H..=H`) and
/// modulation coefficients `a~_{i,q}` indexed by `q + 2H`
/// (`q = -2H..=2H`), returns
/// `sum_{r=-H..=H} |U_r|^2 / |f + r*f0|` with
/// `U_r = sum_m T_m * a~_{m-r}` (truncation `|r| <= H`). A
/// `nu_r == 0` term is a division by zero (the validated main
/// path clears every DC crossing for `|r| <= H`, so this only
/// arises for direct synthetic calls). `pub(crate)` for the F3
/// unit gate.
pub(crate) fn flicker_post_density(
    transfers: &[Complex],
    a_tilde: &[Complex],
    harmonics: usize,
    frequency: f64,
    f0: f64,
) -> f64 {
    let h = harmonics as i64;
    let mut total = 0.0f64;
    for r in -h..=h {
        let mut u = Complex::ZERO;
        for (block, t) in transfers.iter().enumerate() {
            let m = block as i64 - h;
            let q = m - r;
            u = u + *t * a_tilde[(q + 2 * h) as usize];
        }
        let nu = frequency + r as f64 * f0;
        total += u.abs_squared() / nu.abs();
    }
    total
}

/// POST flicker DIAGNOSTIC diagonal for one source (module docs):
/// `sum_r |T_r|^2 |a~_0|^2 / |f + r*f0|`, `r = -H..=H`, with `a~_0`
/// the `q = 0` modulation coefficient. `pub(crate)` for the F3
/// unit gate.
pub(crate) fn flicker_diag_density(
    transfers: &[Complex],
    a_tilde: &[Complex],
    harmonics: usize,
    frequency: f64,
    f0: f64,
) -> f64 {
    let h = harmonics as i64;
    let a0 = a_tilde[(2 * h) as usize];
    let a0_sq = a0.abs_squared();
    let mut total = 0.0f64;
    for (block, t) in transfers.iter().enumerate() {
        let r = block as i64 - h;
        let nu = frequency + r as f64 * f0;
        total += t.abs_squared() * a0_sq / nu.abs();
    }
    total
}

/// Conjugate transpose of a dense complex matrix.
fn conjugate_transpose(matrix: &Matrix<Complex>) -> Matrix<Complex> {
    let size = matrix.size();
    let mut transposed: Matrix<Complex> = Matrix::zeros(size);
    for i in 0..size {
        for j in 0..size {
            transposed.set(i, j, matrix.get(j, i).conj());
        }
    }
    transposed
}

impl Circuit {
    /// Periodic noise (PNoise) about the HB trajectory (see the
    /// module docs for the formulation, conventions, acceptance,
    /// and named rejections).
    pub fn periodic_noise(
        &self,
        options: &PnoiseOptions,
        accuracy: AccuracyMode,
    ) -> Result<PnoiseSolution, SimError> {
        self.periodic_noise_with_trajectory(options, PacTrajectory::Hb, accuracy)
    }

    /// Periodic noise about the trajectory selected by
    /// `trajectory` ([`PacTrajectory::Hb`] reproduces
    /// [`Circuit::periodic_noise`] exactly; [`PacTrajectory::Pss`]
    /// linearizes about a driven-PSS shooting trajectory — see the
    /// module docs and [`crate::pac`]).
    ///
    /// One adjoint solve per output frequency (no source
    /// multiplier); a singular adjoint system or a weighted
    /// residual ratio above one is a named error carrying the
    /// frequency and harmonic context.
    pub fn periodic_noise_with_trajectory(
        &self,
        options: &PnoiseOptions,
        trajectory: PacTrajectory,
        accuracy: AccuracyMode,
    ) -> Result<PnoiseSolution, SimError> {
        options.validate(self.unknowns())?;
        trajectory.validate(options.harmonics)?;
        // Resolve the output node before the trajectory, so an
        // unknown node fails by name without paying for HB/PSS.
        let node_names = self.node_names().to_vec();
        let output_node_index = node_names
            .iter()
            .position(|name| name == &options.output_node)
            .ok_or_else(|| {
                invalid(format!(
                    "PNoise output_node '{}' is not a circuit node: unknown node; \
                     available nodes: [{}]",
                    options.output_node,
                    node_names.join(", ")
                ))
            })?;
        let harmonics = options.harmonics;
        let context = self.pac_context(options.period, harmonics, trajectory)?;
        let trajectory_data =
            self.pac_trajectory_data(&context, options.period, harmonics, trajectory, accuracy)?;
        let n = context.unknowns;
        let blocks = 2 * harmonics + 1;
        let sample_count = trajectory_data.samples.len();
        let samples = trajectory_data.samples;

        let (j_tilde, c_tilde) = pac_conversion_coefficients(self, &context, &samples, harmonics);
        let (terminals, intensity_tilde, flicker_tilde) =
            intensity_tilde_coefficients(self, &context, &samples, harmonics, &options.noise)?;
        let (included_sources, included_source_classes, excluded_sources, excluded_source_classes) =
            source_metadata(self, options.noise.flicker_kf > 0.0);
        let included_source_count = included_sources.len();
        let excluded_source_count = excluded_sources.len();

        let settings = accuracy.settings();
        let mut output_density: Vec<f64> = Vec::with_capacity(options.output_frequencies.len());
        let mut diagonal_density: Vec<f64> = Vec::with_capacity(options.output_frequencies.len());
        let mut cross_term_fraction: Vec<f64> =
            Vec::with_capacity(options.output_frequencies.len());
        let mut residual_ratio = 0.0f64;
        let mut tail_ratio = 0.0f64;
        // S~_{i,0} per source (real by construction).
        let s0: Vec<f64> = intensity_tilde
            .iter()
            .map(|coefficients| coefficients[2 * harmonics].re)
            .collect();

        for frequency in &options.output_frequencies {
            let matrix = pac_block_matrix(&context, &j_tilde, &c_tilde, harmonics, *frequency);
            let adjoint = conjugate_transpose(&matrix);
            let mut rhs = vec![Complex::ZERO; adjoint.size()];
            if output_node_index > 0 {
                rhs[harmonics * n + (output_node_index - 1)] = Complex::real(1.0);
            }
            let y = solve_complex(&adjoint, &rhs).map_err(|message| {
                invalid(format!(
                    "PNoise adjoint block system is singular at output frequency \
                     {frequency:e} Hz with harmonics = {harmonics} (block size {}): \
                     {message}",
                    adjoint.size()
                ))
            })?;
            let ratio = pac_weighted_ratio(&adjoint, &y, &rhs, &context, &settings);
            if ratio > 1.0 || ratio.is_nan() {
                return Err(invalid(format!(
                    "PNoise adjoint block solve did not meet its acceptance at \
                     output frequency {frequency:e} Hz with harmonics = \
                     {harmonics}: weighted residual ratio {ratio:e} exceeds 1 \
                     (direct LU residual this large indicates an \
                     ill-conditioned block system or an assembly scaling \
                     defect, not a tolerance to widen)"
                )));
            }
            residual_ratio = residual_ratio.max(ratio);
            tail_ratio = tail_ratio.max(pac_tail_ratio(&y, harmonics, &context, &settings));

            // Transfers T_{i,m} = conj(y_{m,from}) - conj(y_{m,to})
            // per source i and block m (offset m - H). Ground
            // terminals contribute nothing (no unknown).
            let node_entry = |block: usize, node: usize| -> Complex {
                if node == 0 {
                    Complex::ZERO
                } else {
                    y[block * n + (node - 1)]
                }
            };
            let transfers: Vec<Vec<Complex>> = terminals
                .iter()
                .map(|&(from, to)| {
                    (0..blocks)
                        .map(|block| node_entry(block, from).conj() - node_entry(block, to).conj())
                        .collect()
                })
                .collect();

            let mut diag_total = 0.0f64;
            let mut diag_scale = 0.0f64;
            let mut full_total = 0.0f64;
            let mut full_scale = 0.0f64;
            for (i, source_transfers) in transfers.iter().enumerate() {
                diag_total += s0[i]
                    * source_transfers
                        .iter()
                        .map(|t| t.abs_squared())
                        .sum::<f64>();
                diag_scale += s0[i].abs()
                    * source_transfers
                        .iter()
                        .map(|t| t.abs_squared())
                        .sum::<f64>();
                // Full: sum_{m,m'} T_m conj(T_m') S~_{m-m'}.
                // m, m' are block indices 0..2H (offsets m-H);
                // q = m - m' indexes S~ at q + 2H.
                let coefficients = &intensity_tilde[i];
                let mut full_i = Complex::ZERO;
                for (mi, tm) in source_transfers.iter().enumerate() {
                    for (mj, tmj) in source_transfers.iter().enumerate() {
                        let q = mi as i64 - mj as i64;
                        let term =
                            *tm * tmj.conj() * coefficients[(q + 2 * harmonics as i64) as usize];
                        full_i = full_i + term;
                        full_scale += term.magnitude();
                    }
                }
                full_total += full_i.re;
                // Flicker POST (module docs): independent of the
                // white source, densities add. At KF == 0 the
                // a~ stream is exactly zero, both terms are exact
                // 0.0, and the totals above are bit-identical to
                // the legacy thermal-only sums (loop order kept).
                let flicker_full_i = flicker_post_density(
                    source_transfers,
                    &flicker_tilde[i],
                    harmonics,
                    *frequency,
                    1.0 / options.period,
                );
                let flicker_diag_i = flicker_diag_density(
                    source_transfers,
                    &flicker_tilde[i],
                    harmonics,
                    *frequency,
                    1.0 / options.period,
                );
                diag_total += flicker_diag_i;
                diag_scale += flicker_diag_i;
                full_total += flicker_full_i;
                full_scale += flicker_full_i;
            }
            if !full_total.is_finite() || !diag_total.is_finite() {
                return Err(invalid(format!(
                    "PNoise density at output frequency {frequency:e} Hz with \
                     harmonics = {harmonics} is not finite (full = {full_total:e}, \
                     diagonal = {diag_total:e}): refusing to return a non-finite \
                     density"
                )));
            }
            // Positivity (module docs): beyond the rounding band
            // is a named error, never a clamp; inside the band a
            // negative is rounding around a true zero, reported 0.
            let full_band = 1.0e-12 * full_scale;
            if full_total < -full_band {
                return Err(invalid(format!(
                    "PNoise full-mode output density at output frequency \
                     {frequency:e} Hz with harmonics = {harmonics} is negative \
                     beyond the rounding band ({full_total:e} < -{full_band:e}, \
                     diagonal = {diag_total:e}): an index/conjugation defect \
                     or a negative averaged intensity, refusing to clamp"
                )));
            }
            let diag_band = 1.0e-12 * diag_scale;
            if diag_total < -diag_band {
                return Err(invalid(format!(
                    "PNoise diagonal output density at output frequency \
                     {frequency:e} Hz with harmonics = {harmonics} is negative \
                     beyond the rounding band ({diag_total:e} < -{diag_band:e}): \
                     a negative averaged intensity, refusing to clamp"
                )));
            }
            let full = if full_total < 0.0 { 0.0 } else { full_total };
            let diag = if diag_total < 0.0 { 0.0 } else { diag_total };
            cross_term_fraction.push(if full > 0.0 {
                (full - diag) / full
            } else {
                0.0
            });
            output_density.push(full);
            diagonal_density.push(diag);
        }
        // True maximum over frequencies (may be negative when
        // every fraction is; frequencies are non-empty by
        // validation, so the fold never stays at -inf).
        let cross_term_fraction_max = cross_term_fraction
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);

        Ok(PnoiseSolution {
            frequencies: options.output_frequencies.clone(),
            output_density,
            diagonal_density,
            cross_term_fraction,
            cross_term_fraction_max,
            output_node: options.output_node.clone(),
            period: options.period,
            harmonics,
            samples_per_period: sample_count,
            residual_ratio,
            tail_ratio,
            included_sources,
            excluded_sources,
            included_source_count,
            excluded_source_count,
            included_source_classes,
            excluded_source_classes,
            hb_newton_iterations: trajectory_data.newton_iterations,
            hb_residual_ratio: trajectory_data.residual_ratio,
            hb_tail_ratio: trajectory_data.tail_ratio,
            trajectory,
            trajectory_phase_time: trajectory_data.phase_time,
            pss_period_evaluations: trajectory_data.pss_period_evaluations,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MosfetModel, Waveform, hb::sample_noise_intensities};

    /// Common-source Level-1 stage on a sine LO (saturation
    /// throughout by construction): gate LO
    /// `offset + amplitude * sin`, drain resistor to a 3.3 V rail
    /// sized so `Vds > overdrive` at every phase (at amplitude
    /// 0.3: overdrive 0.3..0.9 V, drain drop ~0.9 V, `Vout` stays
    /// above ~2.4 V), so `gm(t)` and `J(t)` vary smoothly along
    /// the trajectory with no triode/cutoff kink (an earlier
    /// 1.8 V/2 k variant tripped the HB tail guard at Moderate
    /// through exactly that kink). Bare card, no load capacitor.
    fn mosfet_lo_stage(amplitude: f64) -> (Circuit, f64) {
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, 3.3);
        circuit.voltage_waveform(
            "VIN",
            input,
            ground,
            Waveform::Sine {
                offset: 1.0,
                amplitude,
                frequency: 1.0e7,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("RD", vdd, output, 1_000.0);
        let model = MosfetModel {
            lambda: 0.02,
            gamma: 0.0,
            kt1: 0.0,
            ute: 0.0,
            ..MosfetModel::nmos(0.4, 2.0e-6)
        };
        circuit.mosfet("M1", output, input, ground, ground, 1.0e-3, 1.0e-6, model);
        (circuit, 1.0e-7)
    }

    /// G0 (in-crate half; `pac_block_matrix` is crate-private by
    /// design, so the exact signed-block forward-vs-adjoint gate
    /// lives here rather than in `tests/pnoise.rs`): adjoint
    /// transfers against direct forward solves. For every noise
    /// source (resistor `RD`: vdd->out; MOSFET `M1`: out->gnd)
    /// and every block `m` (signed frequency `f + m*f0`, negative
    /// for the low blocks at this probe frequency), inject a unit
    /// current at block `m` (`from` `+1`, `to` `-1`, the
    /// `crate::noise` stamp), solve `A x = rhs` directly, and
    /// compare the block-0 output entry against
    /// `T = conj(y_from) - conj(y_to)` from the single adjoint
    /// solve `A^H y = e_{0,out}`. Any index, conjugation, or stamp
    /// sign defect shows up as an O(1) relative mismatch, not
    /// rounding. Band: dense-LU rounding on both solves -- the
    /// S1-style `5e-9` absolute band is for O(1) transfers against
    /// a different (GMIN-free) matrix; here both solves share the
    /// same `A`, so the difference is two LU rounding paths,
    /// asserted at `1e-9` relative to the largest forward transfer
    /// (printed; block size 55, entries O(1e3) ohm-scale).
    #[test]
    fn g0_adjoint_transfers_match_forward_solves_at_every_block() {
        let (circuit, period) = mosfet_lo_stage(0.3);
        let harmonics = 5usize;
        let hb_options = HbOptions {
            period,
            harmonics,
            ..HbOptions::default()
        };
        let context = circuit.hb_context(&hb_options).unwrap();
        let trajectory_data = circuit
            .pac_trajectory_data(
                &context,
                period,
                harmonics,
                PacTrajectory::Hb,
                AccuracyMode::Moderate,
            )
            .unwrap();
        let samples = trajectory_data.samples;
        let n = context.unknowns;
        let blocks = 2 * harmonics + 1;
        let (j_tilde, c_tilde) =
            pac_conversion_coefficients(&circuit, &context, &samples, harmonics);
        let noise = NoiseParameters {
            flicker_kf: 0.0,
            ..NoiseParameters::default()
        };
        let (terminals, _, _) =
            intensity_tilde_coefficients(&circuit, &context, &samples, harmonics, &noise).unwrap();
        assert_eq!(terminals.len(), 2, "RD resistor + M1 MOSFET sources");

        let frequency = 1.25e7_f64; // f0 = 1e7; nu_-5 = -3.75e7 (signed!)
        let matrix = pac_block_matrix(&context, &j_tilde, &c_tilde, harmonics, frequency);
        let size = matrix.size();
        assert_eq!(size, blocks * n);

        let out_unknown = circuit
            .node_names()
            .iter()
            .position(|name| name == "out")
            .unwrap()
            - 1;
        let adjoint = conjugate_transpose(&matrix);
        let mut rhs_adj = vec![Complex::ZERO; size];
        rhs_adj[harmonics * n + out_unknown] = Complex::real(1.0);
        let y = solve_complex(&adjoint, &rhs_adj).unwrap();

        let mut worst_abs = 0.0f64;
        let mut scale = 0.0f64;
        let mut worst_rel = 0.0f64;
        for &(from, to) in &terminals {
            for block in 0..blocks {
                // Forward: unit injection at this block only.
                let mut rhs = vec![Complex::ZERO; size];
                if from > 0 {
                    rhs[block * n + (from - 1)] = rhs[block * n + (from - 1)] + Complex::real(1.0);
                }
                if to > 0 {
                    rhs[block * n + (to - 1)] = rhs[block * n + (to - 1)] - Complex::real(1.0);
                }
                let x = solve_complex(&matrix, &rhs).unwrap();
                let forward = x[harmonics * n + out_unknown];
                let y_entry = |node: usize| -> Complex {
                    if node == 0 {
                        Complex::ZERO
                    } else {
                        y[block * n + (node - 1)]
                    }
                };
                let adjoint_t = y_entry(from).conj() - y_entry(to).conj();
                let diff = (forward - adjoint_t).magnitude();
                worst_abs = worst_abs.max(diff);
                scale = scale.max(forward.magnitude());
                worst_rel = worst_rel.max(diff / (1.0 + forward.magnitude()));
                println!(
                    "G0 from={from} to={to} block={} nu={:e}: forward={forward:?} \
                     adjoint={adjoint_t:?} |diff|={diff:e}",
                    block as i64 - harmonics as i64,
                    frequency + (block as i64 - harmonics as i64) as f64 / period,
                );
            }
        }
        println!(
            "G0 summary: size={size} worst_abs={worst_abs:e} scale={scale:e} \
             worst_rel={worst_rel:e} rel_to_scale={:e}",
            worst_abs / scale
        );
        assert!(scale > 0.0, "forward transfers must be nonzero");
        assert!(
            worst_abs <= 1.0e-9 * scale,
            "adjoint-vs-forward worst {worst_abs:e} over 1e-9 relative band \
             (scale {scale:e})"
        );
    }

    /// Intensity seam sanity (in-crate): per-sample intensities
    /// are the resistor constant and the MOSFET
    /// `4 k T gamma gm(t)` with `gm > 0` varying along the LO
    /// trajectory, in stable element order. This pins the seam
    /// the DFT in G2 (tests/pnoise.rs) samples.
    #[test]
    fn intensity_seam_varies_with_sample_and_keeps_order() {
        let (circuit, period) = mosfet_lo_stage(0.3);
        let harmonics = 5usize;
        let hb_options = HbOptions {
            period,
            harmonics,
            ..HbOptions::default()
        };
        let context = circuit.hb_context(&hb_options).unwrap();
        let solution = circuit
            .harmonic_balance(&hb_options, AccuracyMode::Moderate)
            .unwrap();
        let node_names = circuit.node_names().to_vec();
        let n = context.unknowns;
        let noise = NoiseParameters::default();
        let mut resistor_values = Vec::new();
        let mut mosfet_values = Vec::new();
        for m in 0..solution.samples_per_period {
            let mut xm = vec![0.0; n];
            for (node_index, name) in node_names.iter().enumerate().skip(1) {
                xm[node_index - 1] = solution.trace(name).unwrap()[m];
            }
            let intensities = sample_noise_intensities(&circuit, &context, &xm, &noise);
            assert_eq!(intensities.len(), 2, "RD + M1 only");
            assert_eq!((intensities[0].from, intensities[0].to), (1, 3));
            assert_eq!((intensities[1].from, intensities[1].to), (3, 0));
            resistor_values.push(intensities[0].white_t);
            mosfet_values.push(intensities[1].white_t);
        }
        let r0 = resistor_values[0];
        assert!(
            resistor_values.iter().all(|v| *v == r0),
            "resistor intensity must be the exact constant 4kT/R"
        );
        let (mn, mx) = mosfet_values
            .iter()
            .fold((f64::INFINITY, 0.0f64), |(lo, hi), v| {
                (lo.min(*v), hi.max(*v))
            });
        println!(
            "intensity seam: resistor={r0:e} (4kT/R = {:e}); mosfet gm-intensity \
             min={mn:e} max={mx:e} ratio={:e}",
            4.0 * icstudio_models::BOLTZMANN_CONSTANT * 300.15 / 1_000.0,
            mx / mn
        );
        assert!(mn > 0.0 && mx > mn * 1.5, "gm(t) must genuinely vary");
    }

    /// Validate mirrors PAC: output-node requirement, HB caps,
    /// point cap, graded work cap (NO source multiplier: block
    /// 882 at 2 points fits exactly as PAC's 1-probe boundary),
    /// DC crossing under the PNoise label, noise-parameter
    /// validation.
    #[test]
    fn pnoise_validate_mirrors_pac_caps() {
        let make = |points: usize, harmonics: usize| PnoiseOptions {
            period: 1.0e-3,
            harmonics,
            output_node: "out".to_string(),
            output_frequencies: vec![900.0; points],
            noise: NoiseParameters::default(),
        };
        make(2, 10)
            .validate(42)
            .expect("2 points at block 882 fits");
        let error = make(3, 10)
            .validate(42)
            .expect_err("3 points at block 882 exceeds the work cap");
        assert!(error.0.contains("work estimate"), "{}", error.0);
        assert!(error.0.contains("no source multiplier"), "{}", error.0);
        let error = make(65, 5)
            .validate(3)
            .expect_err("65 points exceeds the point cap");
        assert!(error.0.contains("exceeds the cap 64"), "{}", error.0);
        make(64, 5).validate(3).expect("64 points at block 33 fits");
        let mut options = make(1, 5);
        options.output_node = "  ".to_string();
        let error = options.validate(3).expect_err("blank output node refused");
        assert!(error.0.contains("output_node is required"), "{}", error.0);
        let mut options = make(1, 5);
        options.output_frequencies = vec![2_000.0];
        let error = options.validate(3).expect_err("DC crossing refused");
        assert!(
            error.0.contains("PNoise input frequency") && error.0.contains("crosses DC"),
            "{}",
            error.0
        );
        let mut options = make(1, 5);
        options.noise.gamma = -1.0;
        let error = options.validate(3).expect_err("negative gamma refused");
        assert!(error.0.contains("gamma"), "{}", error.0);
        // Flicker guard: AF < 0 with KF > 0 refused by name;
        // AF < 0 with KF == 0 admitted (legacy flicker-off).
        let mut options = make(1, 5);
        options.noise.flicker_kf = 1.0e-25;
        options.noise.flicker_af = -1.0;
        let error = options.validate(3).expect_err("AF<0 with KF>0 refused");
        assert!(
            error.0.contains("PNoise flicker AF is negative") && error.0.contains("KF*|Id|^AF"),
            "{}",
            error.0
        );
        let mut options = make(1, 5);
        options.noise.flicker_kf = 0.0;
        options.noise.flicker_af = -1.0;
        options
            .validate(3)
            .expect("AF<0 with KF=0 admitted (legacy flicker-off)");
        println!("PNoise validate unit gate: all named refusals fired");
    }

    /// F3 (in-crate unit gate, synthetic kernel): hand-derived
    /// POST sums against `flicker_post_density` /
    /// `flicker_diag_density` at H = 1, including a near-DC
    /// crossing (`f = f0 + 1000`, so `nu_-1 = 1000` Hz) and the
    /// `|r| <= H` truncation. Transfers are indexed by block
    /// `m + H`; modulation coefficients by `q + 2H`. Expected
    /// values below are written out term-by-term from the module
    /// formula `U_r = sum_m T_m a~_{m-r}`, NOT by re-running the
    /// kernel loop, so an index/conjugation defect (e.g. `m+r`)
    /// shows up as an O(1) mismatch. Band 1e-12 relative: the two
    /// evaluations differ only in summation order of the same
    /// few complex products.
    #[test]
    fn f3_post_kernel_matches_hand_derived_sums() {
        let h = 1usize;
        // T_-1, T_0, T_+1 (deliberately non-conjugate-symmetric
        // synthetic values: the kernel must not assume a~-q =
        // conj(a~_q)).
        let tm = Complex::new(1.0, 2.0);
        let t0 = Complex::new(3.0, -1.0);
        let tp = Complex::new(-0.5, 0.25);
        let transfers = vec![tm, t0, tp];
        // a~_-2, a~_-1, a~_0, a~_+1, a~_+2.
        let am2 = Complex::new(0.30, -0.10);
        let am1 = Complex::new(0.20, 0.40);
        let a0 = Complex::new(1.50, 0.0);
        let ap1 = Complex::new(-0.10, 0.20);
        let ap2 = Complex::new(0.05, 0.35);
        let a_tilde = vec![am2, am1, a0, ap1, ap2];
        let f0 = 1.0e6_f64;
        let frequency = 1.001e6_f64; // nu_-1 = 1000 (near-DC), nu_0 = f, nu_+1 = f+f0

        // Hand-derived U_r:
        //   U_-1 = T_-1 a~_0 + T_0 a~_+1 + T_+1 a~_+2
        //   U_0  = T_-1 a~_-1 + T_0 a~_0 + T_+1 a~_+1
        //   U_+1 = T_-1 a~_-2 + T_0 a~_-1 + T_+1 a~_0
        let u_m1 = tm * a0 + t0 * ap1 + tp * ap2;
        let u_0 = tm * am1 + t0 * a0 + tp * ap1;
        let u_p1 = tm * am2 + t0 * am1 + tp * a0;
        let expected_full = u_m1.abs_squared() / (frequency - f0).abs()
            + u_0.abs_squared() / frequency.abs()
            + u_p1.abs_squared() / (frequency + f0).abs();
        let expected_diag = a0.abs_squared()
            * (tm.abs_squared() / (frequency - f0).abs()
                + t0.abs_squared() / frequency.abs()
                + tp.abs_squared() / (frequency + f0).abs());

        let full = flicker_post_density(&transfers, &a_tilde, h, frequency, f0);
        let diag = flicker_diag_density(&transfers, &a_tilde, h, frequency, f0);
        println!(
            "F3 kernel: full={full:e} expected={expected_full:e} rel={:e}; \
             diag={diag:e} expected={expected_diag:e} rel={:e}; \
             U_-1={u_m1:?} U_0={u_0:?} U_+1={u_p1:?}",
            (full - expected_full).abs() / expected_full,
            (diag - expected_diag).abs() / expected_diag,
        );
        assert!(
            (full - expected_full).abs() <= 1.0e-12 * expected_full,
            "POST full {full:e} vs hand-derived {expected_full:e}"
        );
        assert!(
            (diag - expected_diag).abs() <= 1.0e-12 * expected_diag,
            "POST diag {diag:e} vs hand-derived {expected_diag:e}"
        );

        // Constant-a LTI anchor: only T_0 and a~_0 nonzero ->
        // |T_0|^2 a_0^2 / f (the OP flicker density).
        let zero = Complex::ZERO;
        let t_lti = vec![zero, t0, zero];
        let a_const = vec![zero, zero, a0, zero, zero];
        let lti = flicker_post_density(&t_lti, &a_const, h, frequency, f0);
        let lti_expected = t0.abs_squared() * a0.abs_squared() / frequency;
        println!("F3 LTI anchor: post={lti:e} expected={lti_expected:e}");
        assert!((lti - lti_expected).abs() <= 1.0e-12 * lti_expected);

        // Truncation |r| <= H: with only T_0 present, a~_+2 would
        // feed U_-2 (outside the truncation) and must NOT appear;
        // a~_+1 feeds U_-1 and must. Expected:
        // |T_0|^2 (|a~_+1|^2/|f-f0| + |a~_0|^2/f + |a~_-1|^2/|f+f0|).
        let a_full = vec![am2, am1, a0, ap1, ap2];
        let trunc = flicker_post_density(&t_lti, &a_full, h, frequency, f0);
        let trunc_expected = t0.abs_squared()
            * (ap1.abs_squared() / (frequency - f0).abs()
                + a0.abs_squared() / frequency
                + am1.abs_squared() / (frequency + f0).abs());
        println!("F3 truncation: post={trunc:e} expected={trunc_expected:e}");
        assert!(
            (trunc - trunc_expected).abs() <= 1.0e-12 * trunc_expected,
            "truncated POST {trunc:e} vs hand-derived {trunc_expected:e} \
             (a~_+2 must not contribute)"
        );
    }
}
