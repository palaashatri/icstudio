//! Periodic AC (PAC) analysis: small-signal sideband response about a
//! periodic steady-state trajectory (phase-0 spike: HB trajectory;
//! phase-2 spike: an optional PSS shooting trajectory).
//!
//! [`Circuit::periodic_ac`] linearizes the circuit about the
//! single-tone HB trajectory at the LO period (`1/period`, exactly as
//! in [`crate::hb`]); [`Circuit::periodic_ac_with_trajectory`] with
//! [`PacTrajectory::Pss`] instead linearizes about a driven-PSS
//! shooting trajectory (see "PSS trajectory" below). Both solve, for
//! each requested input frequency,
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
//! ## PSS trajectory (phase-2 spike)
//!
//! [`PacTrajectory::Pss`] runs [`Circuit::periodic_steady_state`] at
//! `time_step = period / steps_per_period` (steps-per-period count,
//! mirroring the autonomous PSS options shape) and samples the
//! solution's node traces at the uniform output grid `tau = i*h`,
//! `i = 0..N` (the duplicated endpoint at `tau = period` is dropped,
//! leaving `N` samples), exactly as the HB path drops its duplicated
//! endpoint. Per-sample device terms at those samples give
//! `(J_m, C_m)`; their DFT over the `N` samples to `2H` harmonics uses
//! [`DftTables`] at arbitrary `N` (the tables are built from the
//! sample count, not from the HB `M = 3*(2H+1)` structure).
//!
//! Phase origin: PSS samples are phase-relative (`tau` from
//! `t_phase = max(delay)` over the periodic sources), while HB
//! samples are absolute (`t` from 0). The conversion coefficients of
//! the PSS trajectory are therefore phase-rotated relative to the HB
//! ones (factor `e^{j q w0 t_phase}` at order `q`), and the sideband
//! phasors rotate by the corresponding per-sideband phase. Sideband
//! *magnitudes* are invariant; complex values are directly comparable
//! only when `t_phase == 0` (zero-delay fixtures). The returned
//! `trajectory_phase_time` records the origin actually used.
//!
//! Sources: the PSS trajectory allows periodic pulse (and sine)
//! sources that HB rejects — the waveform is evaluated by the PSS
//! integrator exactly as in driven PSS, and the sideband block system
//! is unchanged (only the `J~`/`C~` samples differ). The sine-only HB
//! source restrictions do not apply on this path; Verilog-A is still
//! rejected, inherited from PSS. `PacOptions` itself is unchanged (so
//! existing HB callers are byte-identical); the trajectory is selected
//! by the additive [`PacTrajectory`] argument of the
//! `*_with_trajectory` entry points, with the original methods
//! delegating at [`PacTrajectory::Hb`].
//!
//! ## Autonomous PSS trajectory (`PssAutonomous`, bounded subset)
//!
//! [`PacTrajectory::PssAutonomous { steps_per_period }`] runs
//! [`Circuit::periodic_steady_state_autonomous`] with
//! [`AutonomousPssOptions::default`] budgets (only `initial_period`
//! and `steps_per_period` are set from the call): on this variant
//! `PacOptions.period` / `PxfOptions.period` / `PnoiseOptions.period`
//! are the autonomous INITIAL-PERIOD GUESS, not a known period, and
//! the solved period is an output — every solution echoes the solved
//! period in its `period` field. The trajectory is acquired FIRST,
//! the rho guard below is checked against the solved period, and
//! only then is the context built (at the solved period, through
//! the PSS-trajectory context, so the sine-only HB source rules are
//! skipped exactly as on the driven-PSS path; periodic/Verilog-A
//! sources are still refused by name inside autonomous trajectory
//! acquisition). Samples reuse the driven-PSS uniform-grid sampler
//! verbatim at the solved period.
//!
//! Rho guard: with `f0 = 1/T_solved` and `H` harmonics, every
//! probe/output/derived frequency `f` must satisfy
//! `rho(f) = min_{0<=m<=2H} |f/f0 - m| >= RHO_MIN = 3e-2`. A refusal
//! names the surface (`PAC autonomous` / `PXF autonomous` /
//! `PNoise autonomous` / `PNoise conversion autonomous`), `f`,
//! `f0_solved`, the nearest `m`, `rho`, `RHO_MIN`, and `H`. On this
//! variant option validation keeps the finite/positive/caps checks
//! and DEFERS the period-based frequency checks (a DC-crossing
//! check at the guess period would be wrong), so the rho guard is
//! the period-based check, applied post-trajectory. Derivation
//! note: the linearized autonomous block system has a neutral pole
//! at each harmonic `m*f0`; the `H`-truncated block system
//! regularizes that pole into a finite plateau whose height is a
//! truncation artifact, not a physical response, so close-in
//! frequencies are refused by offset (`rho < RHO_MIN`) rather than
//! reported. The unit-phasor linear definition excludes injection
//! pulling/locking (a probe physically driving the oscillator into
//! a nonlinear regime is out of scope here), and close-in
//! (`rho < 0.03`) behaviour is deferred explicitly.
//!
//! Cost/caps: DC-crossing and graded block-work caps are unchanged
//! and count block solves only. PSS-trajectory acquisition has its
//! own n-aware work cap, checked in `pac_trajectory_data` on both
//! the driven-PSS and autonomous-PSS branches BEFORE any shooting
//! (the Hb branch is unaffected): `work = (n + 2) *
//! steps_per_period`, where `n` is the circuit unknown count
//! ([`Circuit::unknowns`]), admitted iff `work <=
//! PAC_TRAJECTORY_MAX_WORK_UNITS = 200_000`. The direct
//! [`Circuit::periodic_steady_state`] API is NOT under this cap —
//! its own period-evaluation budget is the guard there; this cap
//! applies only where this module acquires a trajectory for
//! PAC/PXF/PNoise linearization (PXF and PNoise share
//! `pac_trajectory_data`, so they inherit the same cap).
//!
//! Measured cost model behind the cap (FD-cost probe, macOS M2 Pro,
//! Moderate, 2 inner Newton/step, cold start): wall is approximately
//! `(warmup + S*(n+2)) * steps * k * c(n)`, with `S = 1..=3`
//! shooting iterations observed and `c(n)` the per-step Newton/LU
//! cost; per shooting iteration at `steps = 2000`, `n = 42` costs
//! approx. 28 s debug / 1.7 s release and `n = 100` approx.
//! 250-300 s debug / 15 s release. Boundary points: `n = 42`,
//! `steps = 2000` (work 88_000) is admitted (57 s debug measured
//! cold total); `n = 100`, `steps = 2000` (work 204_000) is refused
//! (606 s debug measured); `n = 42`, `steps = 20000` (work 880_000)
//! is refused (54 s release measured, approx. 0.6 ks debug
//! extrapolated — release is approx. 17x faster measured). The
//! steps-only cap (`PAC_PSS_MAX_STEPS_PER_PERIOD = 20_000`) alone
//! would permit approx. 10^3 s debug runs near `n = 81` at the
//! `H = 5` PAC block cap. Warmup-converged fixtures (shooting = 0)
//! understate the cost by the full shooting Jacobian and must not
//! be extrapolated to cold-start circuits. The sparse solver was
//! measured NOT to be a mitigation here (it fails its line search
//! at `n >= 42`); do not suggest it for this path. The 200_000 cap
//! is calibrated so the worst admitted debug run is tens of
//! seconds to minutes (release approx. 17x faster measured).
//! Acquisition itself is one shooting run at `N` steps (period
//! evaluations each integrating `N` steps, plus `N` device-term
//! samples and an `O(N * (4H+1) * n^2)` DFT), still bounded by
//! `PAC_PSS_MAX_STEPS_PER_PERIOD` on `steps_per_period`.
//! Accuracy asymmetry: the BE PSS trajectory has `O(h)` error
//! invisible to its own shooting residual; run the PSS trajectory at
//! Moderate/Conservative so the shooting tolerance does not plateau
//! the step-doubling difference above the BE term.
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
    AccuracyMode, AccuracySettings, AutonomousPssOptions, Circuit, Complex, Element, HbOptions,
    PssOptions, SimError,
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

/// Hard cap on PSS-trajectory steps per period for PAC/PXF. The PSS
/// trajectory cost is not in the graded block-work cap (see the module
/// docs), so the step count is bounded separately and justified by the
/// measured wall times in `tests/pac_pss_trajectory.rs` (S6): the
/// fixture runs at `N = 20_000` are printed there, and the cap is the
/// largest step count the spike measured as affordable in a debug
/// build on the fixture machine. The n-aware trajectory work cap
/// [`PAC_TRAJECTORY_MAX_WORK_UNITS`] bounds `(n + 2) *
/// steps_per_period` further (see the module docs).
pub(crate) const PAC_PSS_MAX_STEPS_PER_PERIOD: usize = 20_000;

/// Hard cap on n-aware PSS-trajectory work units:
/// `(n + 2) * steps_per_period`, where `n` is the circuit unknown
/// count, must not exceed this budget. Checked in
/// `pac_trajectory_data` before any shooting on the driven-PSS and
/// autonomous-PSS branches (the Hb branch is unaffected; the direct
/// [`Circuit::periodic_steady_state`] API is not capped here — its
/// own period-evaluation budget is its guard). Calibrated by the
/// FD-cost probe in the module docs (macOS M2 Pro, Moderate,
/// 2 inner Newton/step, cold start): `n = 42`, `steps = 2000`
/// (work 88_000) is admitted at 57 s debug measured cold total,
/// while `n = 100`, `steps = 2000` (work 204_000, 606 s debug
/// measured) and `n = 42`, `steps = 20000` (work 880_000, 54 s
/// release measured, approx. 0.6 ks debug extrapolated) are
/// refused, so the worst admitted debug run is tens of seconds to
/// minutes; release measured approx. 17x faster than debug.
pub(crate) const PAC_TRAJECTORY_MAX_WORK_UNITS: u64 = 200_000;

/// Minimum permitted normalized offset `rho` from every harmonic
/// `m*f0_solved` (`0 <= m <= 2H`) on the autonomous trajectory
/// (module docs, "Autonomous PSS trajectory"): frequencies closer
/// than this to a harmonic sit on the truncation-regularized pole
/// plateau and are refused by name after the solved period is known.
pub(crate) const PAC_AUTONOMOUS_RHO_MIN: f64 = 3.0e-2;

/// Trajectory a PAC/PXF run linearizes about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PacTrajectory {
    /// Single-tone harmonic-balance trajectory at `M = 3*(2H+1)`
    /// samples (the phase-0 behaviour; the default).
    #[default]
    Hb,
    /// Driven-PSS shooting trajectory at a fixed step count.
    Pss {
        /// Integration steps per LO period `N`; the PSS time step is
        /// `period / N`. Must satisfy `4*H < N <= 20_000` (the
        /// `PAC_PSS_MAX_STEPS_PER_PERIOD` cap): the lower bound
        /// keeps the `2H`-harmonic conversion DFT below Nyquist, the
        /// upper bound caps the trajectory cost (see the module
        /// docs). There is no recommended default in the core API —
        /// the S6 gate's measured step-doubling behaviour is the
        /// evidence for choosing `N` (see
        /// `tests/pac_pss_trajectory.rs`).
        steps_per_period: usize,
    },
    /// Autonomous-PSS shooting trajectory at a fixed step count:
    /// the period is solved (the caller's period is only the
    /// initial-period guess; see the module docs). Step caps are
    /// the driven-PSS caps (`4*H + 1 ..= 20_000`).
    PssAutonomous {
        /// Integration steps per solved period `N` (the autonomous
        /// PSS step is `T/N` at the current period iterate).
        steps_per_period: usize,
    },
}

impl PacTrajectory {
    /// Validates the trajectory step count against the harmonic count
    /// `H` (`Hb` is always valid; its caps ride on `HbOptions`).
    pub(crate) fn validate(&self, harmonics: usize) -> Result<(), SimError> {
        match self {
            PacTrajectory::Hb => Ok(()),
            PacTrajectory::Pss {
                steps_per_period: steps,
            } => Self::validate_steps("PAC PSS trajectory", *steps, harmonics),
            PacTrajectory::PssAutonomous {
                steps_per_period: steps,
            } => Self::validate_steps("PAC autonomous PSS trajectory", *steps, harmonics),
        }
    }

    fn validate_steps(label: &str, steps: usize, harmonics: usize) -> Result<(), SimError> {
        let minimum = 4 * harmonics + 1;
        if steps < minimum {
            return Err(invalid(format!(
                "{label} steps_per_period {steps} is below the \
                 minimum {minimum} (= 4*harmonics + 1): the conversion \
                 coefficients are DFT'd to 2*harmonics harmonics over the \
                 samples, which aliases at or below the Nyquist count \
                 4*harmonics; increase steps_per_period"
            )));
        }
        if steps > PAC_PSS_MAX_STEPS_PER_PERIOD {
            return Err(invalid(format!(
                "{label} steps_per_period {steps} exceeds the cap \
                 {PAC_PSS_MAX_STEPS_PER_PERIOD}: the PSS trajectory cost is \
                 not counted in the PAC block-work cap, so the step count \
                 is capped separately (one shooting run at this step count \
                 already costs seconds-to-minutes in a debug build; see \
                 the S6 measurements in tests/pac_pss_trajectory.rs); \
                 reduce steps_per_period"
            )));
        }
        Ok(())
    }

    /// Whether this trajectory solves for its period (autonomous).
    pub(crate) fn is_autonomous(&self) -> bool {
        matches!(self, PacTrajectory::PssAutonomous { .. })
    }
}

/// n-aware PSS-trajectory work refusal (module docs, "Cost/caps"):
/// `work = (n + 2) * steps_per_period` for `n` circuit unknowns.
/// Returns `None` when `work` is admitted (`work <=`
/// [`PAC_TRAJECTORY_MAX_WORK_UNITS`]); otherwise a named refusal
/// under `label` (`"PAC PSS trajectory"` or
/// `"PAC autonomous PSS trajectory"`) listing `n`, the step count,
/// the computed work, the cap, and the measured-cost guidance.
/// Checked in `pac_trajectory_data` before any shooting runs.
fn trajectory_work_refusal(n: usize, steps_per_period: usize, label: &str) -> Option<SimError> {
    let work = (n as u128 + 2) * steps_per_period as u128;
    if work <= PAC_TRAJECTORY_MAX_WORK_UNITS as u128 {
        return None;
    }
    Some(invalid(format!(
        "{label} work estimate {work} trajectory-work units \
         ((n + 2) * steps_per_period = ({n} + 2) * {steps_per_period}, \
         n = {n} circuit unknowns, steps_per_period = {steps_per_period}) \
         exceeds the cap {PAC_TRAJECTORY_MAX_WORK_UNITS}: \
         measured cold-start PSS shooting wall (macOS M2 Pro, Moderate, \
         2 inner Newton/step) is approx. 28s debug per shooting iteration \
         at n=42/steps=2000 and approx. 250-300s debug at n=100/steps=2000 \
         (n=42/2000, work 88000, admitted: 57s debug measured cold total; \
         n=100/2000, work 204000, refused: 606s debug measured; \
         n=42/20000, work 880000, refused: 54s release measured, \
         approx. 0.6ks debug extrapolated; release approx. 17x faster \
         measured); reduce steps_per_period or the circuit size"
    )))
}

/// Relative tolerance for the DC-crossing rejection, mirroring the
/// HB sine-frequency tolerance (`1e-9` relative to the larger of
/// the two compared frequencies).
const PAC_DC_CROSSING_REL_TOL: f64 = 1.0e-9;

/// Options for [`Circuit::periodic_ac`].
#[derive(Debug, Clone, PartialEq)]
pub struct PacOptions {
    /// LO period in seconds (the trajectory period); `f0 =
    /// 1/period` is the sideband spacing. On the HB trajectory every
    /// sine source must have frequency `1/period` (the inherited HB
    /// rule); on the PSS trajectory the period must instead be an
    /// integer multiple of every periodic source fundamental (the
    /// PSS rule, which also admits periodic pulses). On the
    /// autonomous trajectory (`PssAutonomous`) this is only the
    /// initial-period guess: the solved period is returned in
    /// [`PacSolution::period`].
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
    /// [`HbOptions::validate`], then the PAC-specific rules. This
    /// is the HB-trajectory validation (the legacy signature);
    /// trajectory-aware entry points use
    /// [`PacOptions::validate_with_trajectory`].
    #[allow(dead_code)] // legacy HB entry point, used by the unit tests
    pub(crate) fn validate(&self, unknowns: usize) -> Result<(), SimError> {
        self.validate_with_trajectory(unknowns, PacTrajectory::Hb)
    }

    /// Validates the options for `trajectory`: as [`PacOptions::validate`],
    /// except on the autonomous trajectory, where the period-based
    /// DC-crossing check at the guess period would be wrong and is
    /// deferred to the post-trajectory rho guard (finite/positive
    /// and caps checks are kept).
    pub(crate) fn validate_with_trajectory(
        &self,
        unknowns: usize,
        trajectory: PacTrajectory,
    ) -> Result<(), SimError> {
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
        if trajectory.is_autonomous() {
            validate_finite_positive_frequencies("PAC", &self.input_frequencies)?;
        } else {
            validate_input_frequency_values(
                "PAC",
                self.period,
                self.harmonics,
                &self.input_frequencies,
            )?;
        }
        Ok(())
    }
}

/// Finite/positive check alone (the autonomous-deferred half of
/// [`validate_input_frequency_values`]; message wording is the
/// legacy helper's, under `label`).
pub(crate) fn validate_finite_positive_frequencies(
    label: &str,
    frequencies: &[f64],
) -> Result<(), SimError> {
    for (index, frequency) in frequencies.iter().enumerate() {
        if !frequency.is_finite() || *frequency <= 0.0 {
            return Err(invalid(format!(
                "{label} input_frequencies[{index}] must be finite and positive \
                 (Hz), got {frequency:e}"
            )));
        }
    }
    Ok(())
}

/// Autonomous rho guard (module docs): for every frequency `f`,
/// `rho(f) = min_{0<=m<=2H} |f/f0_solved - m|` must be at least
/// [`PAC_AUTONOMOUS_RHO_MIN`]. `label` names the surface
/// (`"PAC autonomous"`, `"PXF autonomous"`, `"PNoise autonomous"`,
/// or `"PNoise conversion autonomous"`) and prefixes the refusal,
/// which also names `f`, `f0_solved`, the nearest `m`, `rho`,
/// `RHO_MIN`, and `H`. Frequencies are assumed finite/positive
/// (checked in option validation / the derived-axis check).
pub(crate) fn validate_autonomous_rho(
    label: &str,
    period_solved: f64,
    harmonics: usize,
    frequencies: &[f64],
) -> Result<(), SimError> {
    let f0_solved = 1.0 / period_solved;
    for &frequency in frequencies {
        let ratio = frequency / f0_solved;
        let mut nearest_m = 0usize;
        let mut rho = ratio.abs();
        for m in 1..=(2 * harmonics) {
            let distance = (ratio - m as f64).abs();
            if distance < rho {
                rho = distance;
                nearest_m = m;
            }
        }
        if rho < PAC_AUTONOMOUS_RHO_MIN {
            return Err(invalid(format!(
                "{label} frequency {frequency:e} Hz is too close to a harmonic \
                 of the solved autonomous period: f0_solved = {f0_solved:e} Hz, \
                 nearest m = {nearest_m} (0..=2H), rho = {rho:e}, \
                 RHO_MIN = {PAC_AUTONOMOUS_RHO_MIN:e}, harmonics H = {harmonics}: \
                 rho = min_{{0<=m<=2H}} |f/f0_solved - m| must be >= RHO_MIN; \
                 move the frequency clear of every m*f0_solved by at least \
                 RHO_MIN*f0_solved"
            )));
        }
    }
    Ok(())
}

/// Shared finite/positive and DC-crossing checks for PAC/PXF
/// input frequencies and PNoise output frequencies (`label` is
/// `"PAC"`, `"PXF"`, or `"PNoise"` and prefixes every message,
/// so PAC's named errors are unchanged).
pub(crate) fn validate_input_frequency_values(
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
    /// LO period in seconds (the trajectory period); `f0 =
    /// 1/period` is the sideband spacing. On the HB trajectory every
    /// sine source must have frequency `1/period` (the inherited HB
    /// rule); on the PSS trajectory the period must instead be an
    /// integer multiple of every periodic source fundamental (the
    /// PSS rule, which also admits periodic pulses). On the
    /// autonomous trajectory (`PssAutonomous`) this is only the
    /// initial-period guess: the solved period is returned in
    /// [`PxfSolution::period`].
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
    /// is no multi-RHS reuse; see the module docs). This is the
    /// HB-trajectory validation (the legacy signature);
    /// trajectory-aware entry points use
    /// [`PxfOptions::validate_with_trajectory`].
    #[allow(dead_code)] // legacy HB entry point, used by the unit tests
    pub(crate) fn validate(&self, unknowns: usize) -> Result<(), SimError> {
        self.validate_with_trajectory(unknowns, PacTrajectory::Hb)
    }

    /// Validates the options for `trajectory`: as [`PxfOptions::validate`],
    /// except on the autonomous trajectory, where the period-based
    /// DC-crossing check at the guess period is deferred to the
    /// post-trajectory rho guard (finite/positive and caps kept).
    pub(crate) fn validate_with_trajectory(
        &self,
        unknowns: usize,
        trajectory: PacTrajectory,
    ) -> Result<(), SimError> {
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
        if trajectory.is_autonomous() {
            validate_finite_positive_frequencies("PXF", &self.input_frequencies)?;
        } else {
            validate_input_frequency_values(
                "PXF",
                self.period,
                self.harmonics,
                &self.input_frequencies,
            )?;
        }
        Ok(())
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
/// describe the trajectory that was linearized about: on the HB path
/// they are the HB counters; on the PSS path `hb_newton_iterations`
/// holds the PSS shooting iterations, `hb_residual_ratio` the PSS
/// shooting residual ratio, and `hb_tail_ratio` is `0.0` (a shooting
/// trajectory has no harmonic tail). `trajectory`,
/// `trajectory_phase_time` (0 for HB, the PSS `t_phase` otherwise),
/// and `pss_period_evaluations` (0 for HB) record the trajectory
/// choice explicitly. `period` is the options period on the HB and
/// driven-PSS paths and the SOLVED period on the autonomous path
/// (where the options period was only the initial guess).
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
    pub trajectory: PacTrajectory,
    pub trajectory_phase_time: f64,
    pub pss_period_evaluations: usize,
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
/// single values because the trajectory is computed ONCE and
/// shared by every probe column (for the PSS-path reinterpretation
/// of `hb_*` and the `trajectory*`/`pss_*` fields, see
/// [`PacSolution`]).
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
    pub trajectory: PacTrajectory,
    pub trajectory_phase_time: f64,
    pub pss_period_evaluations: usize,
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
pub(crate) fn complex_coefficients(
    real_coefficients: &[f64],
    max_q: usize,
    count: usize,
) -> Vec<Complex> {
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

/// Assembles the PAC block matrix for one input frequency:
/// sideband-major blocks `k = -H..=H`, unknowns in circuit order
/// within each block (see the module docs for `A[k,p]`). Extracted
/// matrix-only from [`pac_block_system`] so the periodic-noise
/// adjoint can assemble `A(f)` once per output frequency and solve
/// against `A(f)^H` without duplicating the assembly; the entry
/// arithmetic below is byte-for-byte the former inline assembly.
pub(crate) fn pac_block_matrix(
    context: &HbContext,
    j_tilde: &[Matrix<Complex>],
    c_tilde: &[Matrix<Complex>],
    harmonics: usize,
    input_frequency: f64,
) -> Matrix<Complex> {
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
    matrix
}

/// Assembles the PAC block system for one input frequency:
/// [`pac_block_matrix`] plus `rhs_block` (length `n`) placed in the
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
    let matrix = pac_block_matrix(context, j_tilde, c_tilde, harmonics, input_frequency);
    let mut rhs = vec![Complex::ZERO; size];
    rhs[harmonics * n..(harmonics + 1) * n].copy_from_slice(rhs_block);
    (matrix, rhs)
}

/// Weighted complex residual ratio: per row `|R_i| / (tol_i +
/// reltol * scale_i)` with `scale_i = sum_j |A_ij X_j| + |B_i|` and
/// `tol` = `abstol` for a node row, `vntol` for a branch row (the
/// [`crate::hb`] weighted-ratio pattern, complex magnitudes).
pub(crate) fn pac_weighted_ratio(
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
        // A scale overflowing to infinity must fail, not read as a
        // zero ratio (finite/∞) -- mirrors hb/pss ratio guards.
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

/// Sideband tail ratio for one solved frequency: per unknown, the
/// larger extreme-sideband magnitude (`k = +/-H`) over
/// `tol + reltol * max_k |X_k|`, `tol` by unknown kind (`vntol` for
/// node voltages, `abstol` for branch currents). Reported only —
/// see the module docs.
pub(crate) fn pac_tail_ratio(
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
        // Non-finite scale (denominator) fails closed, never 0.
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

/// Per-sample unknown vectors from a PSS solution's traces: node
/// voltages at the first `steps_per_period` output-grid points
/// (duplicated endpoint dropped), branch entries zero (the device
/// evaluators read only node voltages). The PSS output grid is the
/// uniform phase-relative grid `tau = i*h`, `i = 0..=N` (breakpoint
/// subdivision inside an interval never emits extra samples), and
/// that uniformity is checked here by name rather than assumed: a
/// non-uniform or wrong-length PSS grid would silently alias the
/// conversion DFT.
fn pss_trajectory_samples(
    node_names: &[String],
    pss_solution: &crate::PssSolution,
    steps_per_period: usize,
    period: f64,
    unknowns: usize,
) -> Result<Vec<Vec<f64>>, SimError> {
    let expected = steps_per_period + 1;
    if pss_solution.times.len() != expected {
        return Err(invalid(format!(
            "PAC PSS trajectory grid has {} time samples, expected {expected} \
             (steps_per_period + 1): the uniform output grid is required for \
             the conversion DFT",
            pss_solution.times.len()
        )));
    }
    let h = period / steps_per_period as f64;
    // Floating-point grid points are `t_phase + i*h` minus `t_phase` in
    // PSS, so deviations are a few ulps of the phase time; 1e-6*h is a
    // generous bound that still catches a genuinely non-uniform grid.
    let tolerance = 1.0e-6 * h + 1.0e-12 * period;
    for (index, &tau) in pss_solution.times.iter().enumerate() {
        let deviation = (tau - index as f64 * h).abs();
        if !matches!(
            deviation.partial_cmp(&tolerance),
            Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
        ) {
            return Err(invalid(format!(
                "PAC PSS trajectory time grid is not uniform: times[{index}] = \
                 {tau:e} s deviates from the uniform grid {expected_i:e} s by \
                 {deviation:e} s (tolerance {tolerance:e} s, h = {h:e} s); the \
                 conversion DFT requires uniform samples",
                expected_i = index as f64 * h
            )));
        }
    }
    for name in node_names {
        let trace_len = pss_solution.trace(name).map_or(0, <[_]>::len);
        if trace_len != expected {
            return Err(invalid(format!(
                "PAC PSS trajectory trace for node '{name}' has {trace_len} \
                 samples, expected {expected} (steps_per_period + 1)"
            )));
        }
    }
    let mut samples = Vec::with_capacity(steps_per_period);
    for m in 0..steps_per_period {
        let mut xm = vec![0.0; unknowns];
        for (node_index, name) in node_names.iter().enumerate().skip(1) {
            xm[node_index - 1] = pss_solution.trace(name).unwrap_or(&[])[m];
        }
        samples.push(xm);
    }
    Ok(samples)
}

/// One computed PAC/PXF trajectory: per-sample unknown vectors plus
/// the trajectory solver's counters, mapped onto the solution
/// `hb_*` fields (see [`PacSolution`]).
pub(crate) struct PacTrajectoryData {
    pub(crate) samples: Vec<Vec<f64>>,
    /// Trajectory period: the options period on the HB/driven-PSS
    /// paths, the solved period on the autonomous path.
    pub(crate) period: f64,
    pub(crate) newton_iterations: usize,
    pub(crate) residual_ratio: f64,
    pub(crate) tail_ratio: f64,
    pub(crate) phase_time: f64,
    pub(crate) pss_period_evaluations: usize,
}

impl Circuit {
    /// Computes the PAC/PXF large-signal trajectory for `trajectory`
    /// (HB or PSS) and returns its per-sample unknown vectors and
    /// solver counters. Shared by PAC and PXF so both accept exactly
    /// the same trajectory options. Failures of the underlying
    /// HB/PSS run propagate by name.
    pub(crate) fn pac_trajectory_data(
        &self,
        period: f64,
        harmonics: usize,
        trajectory: PacTrajectory,
        accuracy: AccuracyMode,
    ) -> Result<PacTrajectoryData, SimError> {
        let node_names = self.node_names().to_vec();
        let n = self.unknowns();
        match trajectory {
            PacTrajectory::Hb => {
                let hb_options = HbOptions {
                    period,
                    harmonics,
                    ..HbOptions::default()
                };
                let hb_solution = self.harmonic_balance(&hb_options, accuracy)?;
                let samples = trajectory_samples(&node_names, &hb_solution, n);
                Ok(PacTrajectoryData {
                    samples,
                    period,
                    newton_iterations: hb_solution.newton_iterations,
                    residual_ratio: hb_solution.residual_ratio,
                    tail_ratio: hb_solution.tail_ratio,
                    phase_time: 0.0,
                    pss_period_evaluations: 0,
                })
            }
            PacTrajectory::Pss { steps_per_period } => {
                // n-aware trajectory work cap, before any shooting
                // (module docs, "Cost/caps"); the Hb branch above is
                // unaffected.
                if let Some(error) =
                    trajectory_work_refusal(n, steps_per_period, "PAC PSS trajectory")
                {
                    return Err(error);
                }
                let pss_options = PssOptions {
                    period,
                    time_step: period / steps_per_period as f64,
                    ..PssOptions::default()
                };
                let pss_solution = self.periodic_steady_state(&pss_options, accuracy)?;
                let samples = pss_trajectory_samples(
                    &node_names,
                    &pss_solution,
                    steps_per_period,
                    period,
                    n,
                )?;
                Ok(PacTrajectoryData {
                    samples,
                    period,
                    newton_iterations: pss_solution.shooting_iterations,
                    residual_ratio: pss_solution.residual_ratio,
                    tail_ratio: 0.0,
                    phase_time: pss_solution.phase_time,
                    pss_period_evaluations: pss_solution.period_evaluations,
                })
            }
            PacTrajectory::PssAutonomous { steps_per_period } => {
                // Same n-aware trajectory work cap as the driven
                // branch (acquisition cost is identical), before any
                // shooting (module docs, "Cost/caps").
                if let Some(error) =
                    trajectory_work_refusal(n, steps_per_period, "PAC autonomous PSS trajectory")
                {
                    return Err(error);
                }
                let autonomous_options = AutonomousPssOptions {
                    initial_period: period,
                    steps_per_period,
                    ..AutonomousPssOptions::default()
                };
                let pss_solution =
                    self.periodic_steady_state_autonomous(&autonomous_options, accuracy)?;
                let samples = pss_trajectory_samples(
                    &node_names,
                    &pss_solution,
                    steps_per_period,
                    pss_solution.period,
                    n,
                )?;
                Ok(PacTrajectoryData {
                    samples,
                    period: pss_solution.period,
                    newton_iterations: pss_solution.shooting_iterations,
                    residual_ratio: pss_solution.residual_ratio,
                    tail_ratio: 0.0,
                    phase_time: pss_solution.phase_time,
                    pss_period_evaluations: pss_solution.period_evaluations,
                })
            }
        }
    }

    /// The HB-shaped context for `trajectory`: the ordinary HB
    /// context (with its sine-only source rules) on the HB path, the
    /// PSS-trajectory context (linear stamps only; PSS applies the
    /// source rules) on the PSS path, and the same PSS-trajectory
    /// context on the autonomous path (callers pass the solved
    /// period there).
    pub(crate) fn pac_context(
        &self,
        period: f64,
        harmonics: usize,
        trajectory: PacTrajectory,
    ) -> Result<HbContext, SimError> {
        let hb_options = HbOptions {
            period,
            harmonics,
            ..HbOptions::default()
        };
        match trajectory {
            PacTrajectory::Hb => self.hb_context(&hb_options),
            PacTrajectory::Pss { .. } | PacTrajectory::PssAutonomous { .. } => {
                self.hb_context_for_pss_trajectory(&hb_options)
            }
        }
    }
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
        self.periodic_ac_with_trajectory(options, PacTrajectory::Hb, accuracy)
    }

    /// Periodic AC (PAC) analysis about the trajectory selected by
    /// `trajectory` ([`PacTrajectory::Hb`] reproduces
    /// [`Circuit::periodic_ac`] exactly; [`PacTrajectory::Pss`]
    /// linearizes about a driven-PSS shooting trajectory;
    /// [`PacTrajectory::PssAutonomous`] linearizes about an
    /// autonomous-PSS trajectory at the solved period, with the
    /// rho guard — see the module docs for the formulation,
    /// phase-origin convention, acceptance, and named rejections).
    ///
    /// The trajectory solver's failures propagate by name; the HB
    /// context is rebuilt for the linear stamps and the per-sample
    /// device terms (via the PSS-trajectory context on the PSS path,
    /// where the sine-only HB source rules do not apply). Every input
    /// frequency then solves one dense complex block system; a
    /// singular block system or a weighted residual ratio above one
    /// is a named error carrying the frequency and harmonic context.
    pub fn periodic_ac_with_trajectory(
        &self,
        options: &PacOptions,
        trajectory: PacTrajectory,
        accuracy: AccuracyMode,
    ) -> Result<PacSolution, SimError> {
        options.validate_with_trajectory(self.unknowns(), trajectory)?;
        trajectory.validate(options.harmonics)?;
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
        let harmonics = options.harmonics;
        // Trajectory first (reorder only on the HB/driven paths,
        // whose period is unchanged): on the autonomous path the
        // rho guard and the context both need the solved period.
        let trajectory_data =
            self.pac_trajectory_data(options.period, harmonics, trajectory, accuracy)?;
        if trajectory.is_autonomous() {
            validate_autonomous_rho(
                "PAC autonomous",
                trajectory_data.period,
                harmonics,
                &options.input_frequencies,
            )?;
        }
        let period_solved = trajectory_data.period;
        let context = self.pac_context(period_solved, harmonics, trajectory)?;
        let n = context.unknowns;
        let node_names = self.node_names().to_vec();
        let sample_count = trajectory_data.samples.len();
        let samples = trajectory_data.samples;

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
            period: period_solved,
            harmonics,
            input_frequencies: options.input_frequencies.clone(),
            sideband_offsets: offsets,
            nodes: node_names,
            values,
            samples_per_period: sample_count,
            residual_ratio,
            tail_ratio,
            hb_newton_iterations: trajectory_data.newton_iterations,
            hb_residual_ratio: trajectory_data.residual_ratio,
            hb_tail_ratio: trajectory_data.tail_ratio,
            trajectory,
            trajectory_phase_time: trajectory_data.phase_time,
            pss_period_evaluations: trajectory_data.pss_period_evaluations,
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
        self.periodic_pxf_with_trajectory(options, PacTrajectory::Hb, accuracy)
    }

    /// Periodic transfer functions about the trajectory selected by
    /// `trajectory` ([`PacTrajectory::Hb`] reproduces
    /// [`Circuit::periodic_pxf`] exactly; [`PacTrajectory::Pss`]
    /// shares the PSS trajectory across all probes exactly as the HB
    /// path shares its trajectory; [`PacTrajectory::PssAutonomous`]
    /// shares the autonomous trajectory at the solved period, with
    /// the rho guard — see the module docs and
    /// [`Circuit::periodic_ac_with_trajectory`]).
    pub fn periodic_pxf_with_trajectory(
        &self,
        options: &PxfOptions,
        trajectory: PacTrajectory,
        accuracy: AccuracyMode,
    ) -> Result<PxfSolution, SimError> {
        options.validate_with_trajectory(self.unknowns(), trajectory)?;
        trajectory.validate(options.harmonics)?;
        // Resolve every probe RHS before the trajectory, so an
        // unknown probe fails by name without paying for HB/PSS.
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
        let harmonics = options.harmonics;
        // The trajectory is computed ONCE for all probes; acquired
        // first so the autonomous rho guard/context use the solved
        // period (reorder only on the HB/driven paths).
        let trajectory_data =
            self.pac_trajectory_data(options.period, harmonics, trajectory, accuracy)?;
        if trajectory.is_autonomous() {
            validate_autonomous_rho(
                "PXF autonomous",
                trajectory_data.period,
                harmonics,
                &options.input_frequencies,
            )?;
        }
        let period_solved = trajectory_data.period;
        let context = self.pac_context(period_solved, harmonics, trajectory)?;
        let n = context.unknowns;
        let node_names = self.node_names().to_vec();
        let sample_count = trajectory_data.samples.len();
        let samples = trajectory_data.samples;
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
            period: period_solved,
            harmonics,
            input_sources: options.input_sources.clone(),
            input_frequencies: options.input_frequencies.clone(),
            sideband_offsets: offsets,
            nodes: node_names,
            values,
            samples_per_period: sample_count,
            residual_ratio,
            tail_ratio,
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

    /// PSS-trajectory step-count validation: the Nyquist floor
    /// `4H + 1` and the measured-cost cap
    /// [`PAC_PSS_MAX_STEPS_PER_PERIOD`] refuse by name; `Hb` is
    /// unconstrained here (its caps ride on `HbOptions`).
    #[test]
    fn pac_pss_trajectory_validate_enforces_nyquist_floor_and_cap() {
        let harmonics = 5usize;
        PacTrajectory::Hb
            .validate(harmonics)
            .expect("HB trajectory needs no step count");
        PacTrajectory::Pss {
            steps_per_period: 4 * harmonics + 1,
        }
        .validate(harmonics)
        .expect("Nyquist floor admitted");
        let error = PacTrajectory::Pss {
            steps_per_period: 4 * harmonics,
        }
        .validate(harmonics)
        .expect_err("at/below Nyquist refused");
        assert!(error.0.contains("below the minimum"), "{}", error.0);
        PacTrajectory::Pss {
            steps_per_period: PAC_PSS_MAX_STEPS_PER_PERIOD,
        }
        .validate(harmonics)
        .expect("cap admitted");
        let error = PacTrajectory::Pss {
            steps_per_period: PAC_PSS_MAX_STEPS_PER_PERIOD + 1,
        }
        .validate(harmonics)
        .expect_err("above cap refused");
        assert!(error.0.contains("exceeds the cap"), "{}", error.0);
        println!(
            "PAC PSS trajectory validate: floor={} cap={PAC_PSS_MAX_STEPS_PER_PERIOD}",
            4 * harmonics + 1
        );
    }

    /// Trajectory-work cap boundary (unit half): the shared helper
    /// admits work exactly at [`PAC_TRAJECTORY_MAX_WORK_UNITS`] and
    /// refuses one unit over, under both acquisition labels, and
    /// reproduces the FD-cost probe arithmetic: `(42 + 2) * 2000 =
    /// 88000` admitted, `(100 + 2) * 2000 = 204000` refused,
    /// `(42 + 2) * 20000 = 880000` refused, `(3 + 2) * 20000 =
    /// 100000` admitted. Exact-cap pair `(98 + 2) * 2000 = 200000`
    /// and exact-over pair `(1 + 2) * 66667 = 200001` pin the
    /// boundary itself (the helper is pure arithmetic; the
    /// step-count cap rides on `PacTrajectory::validate`).
    #[test]
    fn trajectory_work_refusal_boundary_is_200000_for_both_labels() {
        for label in ["PAC PSS trajectory", "PAC autonomous PSS trajectory"] {
            println!(
                "{label}: work (98+2)*2000 = {}; (1+2)*66667 = {}; \
                 (42+2)*2000 = {}; (100+2)*2000 = {}; (42+2)*20000 = {}; \
                 (3+2)*20000 = {}; cap = {PAC_TRAJECTORY_MAX_WORK_UNITS}",
                100 * 2000,
                3 * 66667,
                44 * 2000,
                102 * 2000,
                44 * 20000,
                5 * 20000
            );
            assert!(
                trajectory_work_refusal(98, 2000, label).is_none(),
                "{label}: work 200000 must be admitted"
            );
            assert!(
                trajectory_work_refusal(42, 2000, label).is_none(),
                "{label}: work 88000 must be admitted"
            );
            assert!(
                trajectory_work_refusal(3, 20000, label).is_none(),
                "{label}: work 100000 must be admitted"
            );
            let error =
                trajectory_work_refusal(1, 66667, label).expect("work 200001 must be refused");
            println!("{label} boundary refusal (200001): {}", error.0);
            assert!(error.0.contains(label), "{}", error.0);
            assert!(error.0.contains("work estimate 200001"), "{}", error.0);
            assert!(error.0.contains("n = 1 circuit unknowns"), "{}", error.0);
            assert!(error.0.contains("steps_per_period = 66667"), "{}", error.0);
            assert!(error.0.contains("cap 200000"), "{}", error.0);
            let error =
                trajectory_work_refusal(100, 2000, label).expect("work 204000 must be refused");
            assert!(error.0.contains("work estimate 204000"), "{}", error.0);
            assert!(error.0.contains("n = 100 circuit unknowns"), "{}", error.0);
            let error =
                trajectory_work_refusal(42, 20000, label).expect("work 880000 must be refused");
            println!("{label} probe refusal (880000): {}", error.0);
            assert!(error.0.contains("work estimate 880000"), "{}", error.0);
            assert!(error.0.contains("n = 42 circuit unknowns"), "{}", error.0);
            assert!(error.0.contains("steps_per_period = 20000"), "{}", error.0);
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
