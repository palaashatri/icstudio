//! Shared simulation workflow: one request, one run manifest, one summary.
//!
//! This module is the SDK entry point behind the CLI `simulate` command, the
//! MCP `simulate` tool, the workbench `Simulate` action, and any programmatic
//! caller. A [`SimulationRequest`] names a stored schematic, one analysis, the
//! structural device package, the compact-model package, and whether to
//! persist. [`run_simulation`] loads the schematic from the project store,
//! flattens it against every stored schematic, binds the model package, runs
//! the analysis, and derives the run identity from the canonical netlist, the
//! model package, and the analysis parameters. The same request therefore
//! produces the same [`RunManifest`] and the same bounded
//! [`SimulationSummary::to_json`] text on every surface.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use icstudio_models::{DeviceModel, DeviceModelPackage};
use icstudio_netlist::{DeviceKind, Netlist, SpiceWriter};
use icstudio_pdk::DevicePackage;
use icstudio_platform::evidence::fnv1a64;
use icstudio_platform::json::escape;
use icstudio_project::{ProjectStore, ProjectStoreError};
use icstudio_results::{ResultSet, ResultStore, RunManifest, Signal};
use icstudio_schematic::{
    Schematic, SchematicError, SchematicStore, netlist_with_package,
    schematic_kind_for_primitive_device,
};

use crate::{
    AccuracyMode, AdaptiveOptions, AutonomousPssOptions, Circuit, DiodeModel, Element, HbOptions,
    MosBias, MosfetKind, MosfetModel, NoiseParameters, NoiseResult, PacOptions, PacSolution,
    PacTrajectory, PnoiseOptions, PnoiseSolution, PssOptions, PxfOptions, PxfSolution, SimError,
    SolverKind, TransientSolution, VerilogAModule, from_netlist, from_netlist_with_model_package,
};

/// Structural primitive-device package used when a request does not name one.
pub const DEFAULT_DEVICE_PACKAGE: &str = "sky130_style";
/// Compact device-model package used when a request does not name one.
pub const DEFAULT_MODEL_PACKAGE: &str = "open_demo_level1";
/// Solver recorded in every run manifest.
pub const SOLVER: &str = "icstudio-reference";
/// Solver version recorded in every run manifest.
pub const SOLVER_VERSION: &str = "0.1.0";
/// Maximum node voltages carried by one bounded summary.
pub const MAX_SUMMARY_NODES: usize = 64;
/// Maximum samples per signal carried by one bounded sweep summary.
pub const MAX_SUMMARY_POINTS: usize = 16;
/// Maximum signals carried by one bounded sweep summary.
pub const MAX_SUMMARY_SIGNALS: usize = 16;
/// Significant digits for every voltage in a summary.
pub const VOLTAGE_DIGITS: usize = 6;
/// Project id used by a non-persisted run when no project snapshot exists.
pub const UNVERSIONED_PROJECT_ID: &str = "unversioned";

/// One analysis request.
#[derive(Debug, Clone, PartialEq)]
pub enum Analysis {
    /// DC operating point.
    Op,
    /// DC sweep of one independent source.
    Dc {
        /// Independent source instance name (flattened, e.g. `V_V1`).
        source: String,
        /// First swept value.
        start: f64,
        /// Last swept value.
        stop: f64,
        /// Sweep increment.
        step: f64,
    },
    /// Time-domain transient analysis with a fixed step.
    Tran {
        /// Step in seconds.
        time_step: f64,
        /// Last simulated time in seconds.
        stop_time: f64,
    },
    /// Periodic steady state (driven shooting PSS) over one stimulus period.
    Pss {
        /// Stimulus period in seconds.
        period: f64,
        /// Fixed integration step in seconds within the period.
        time_step: f64,
    },
    /// Autonomous (free-running oscillator) periodic steady state by
    /// shooting over `(state, period)`: the period is solved, not given.
    ///
    /// The step count per period is fixed at
    /// [`Self::PssAutonomous::steps_per_period`] and the integration step
    /// inside a period evaluation is `T / steps_per_period`, so there is
    /// no fixed `time_step` to store. Surfaces that take a period plus a
    /// time step (a later CLI surface) compute the count as
    /// `round(period / time_step)` at request build and carry the count
    /// here.
    PssAutonomous {
        /// First period guess in seconds.
        initial_period: f64,
        /// Fixed number of integration steps per period.
        steps_per_period: u32,
    },
    /// Periodic steady state by harmonic balance (single-tone driven)
    /// over one stimulus period, truncated to `harmonics` harmonics.
    ///
    /// The sample count `M = 3 * (2H + 1)` per period is derived from
    /// `harmonics` by the core solver, so it is not stored or folded
    /// into the run identity separately. HB measure experiments are
    /// deferred: this slice wires no experiment/measurement surface to
    /// HB runs (no experiment wiring), only the analysis, its sweep
    /// summary, and its bounded HB summary block.
    Hb {
        /// Stimulus period in seconds.
        period: f64,
        /// Number of retained harmonics `H` (1..=10, enforced by the
        /// core HB validation at run time).
        harmonics: usize,
    },
    /// Small-signal AC sweep, logarithmically spaced.
    Ac {
        /// First frequency in hertz.
        start_frequency: f64,
        /// Last frequency in hertz.
        stop_frequency: f64,
        /// Number of frequency points.
        points: usize,
    },
    /// Periodic AC (PAC): the small-signal sideband response about
    /// a periodic steady-state trajectory at the LO period
    /// (`1/period`, exactly as in [`Self::Hb`]) selected by
    /// `trajectory_steps`, for the input
    /// frequencies log-spaced over
    /// `start_frequency..=stop_frequency` (`points` points, through
    /// the core's `ac_frequencies`). For each input frequency the
    /// response is solved at the sidebands `f_in + k*f0`,
    /// `k = -H..=H` (the core [`crate::PacOptions`] cap `H` in
    /// `1..=10` applies; on the HB trajectory the derived sample
    /// count `M = 3 * (2H + 1)` is not stored or folded separately,
    /// and on the PSS trajectory the sample count is
    /// `trajectory_steps`).
    ///
    /// Trajectory selection: `trajectory_steps == 0` selects the
    /// harmonic-balance trajectory ([`PacTrajectory::Hb`], the
    /// historical default); `trajectory_steps > 0` selects the
    /// driven-PSS shooting trajectory
    /// ([`PacTrajectory::Pss`] with
    /// `steps_per_period == trajectory_steps`, time step
    /// `period / trajectory_steps`), subject to the core caps
    /// `4 * harmonics + 1 <= trajectory_steps <= 20_000`
    /// ([`PacTrajectory::validate`], surfacing as named runtime
    /// errors). The PSS path admits periodic pulse LO sources the
    /// HB path rejects by name; both behaviours are preserved per
    /// mode (the sine-only HB source rules apply only on the HB
    /// path). Cost caveat, stated honestly: the PSS trajectory is
    /// one shooting run at `trajectory_steps` steps (period
    /// evaluations each integrating that many steps, including
    /// finite-difference shooting-Jacobian columns) and is NOT
    /// counted in the PAC block-work cap, so the step count is
    /// capped separately above; the spike's measured wall times
    /// are on warmup-converged fixtures, and the finite-difference
    /// shooting cost at large step counts is unmeasured beyond
    /// those fixtures.
    ///
    /// Autonomous selection: `autonomous == true` (with
    /// `trajectory_steps > 0`, required — see below) selects
    /// instead [`PacTrajectory::PssAutonomous`] with
    /// `steps_per_period == trajectory_steps`: `period` is then
    /// only the initial-period GUESS, the core solves for the
    /// period, and the solved period echoes in the summary's
    /// `period` field (taken from `solution.period`, never the
    /// guess). Summaries/JSON gain NO new keys (the existing
    /// trajectory JSON distinguishes via
    /// `"trajectory":"pss-autonomous"`). The core rho guard
    /// (`rho >= 3e-2` against the SOLVED harmonics, a named
    /// runtime refusal) applies, as does the trajectory work cap
    /// `(n + 2) * steps <= 200_000` in the core trajectory
    /// acquisition. `autonomous == true` with
    /// `trajectory_steps == 0` is NOT pre-checked here or in
    /// `resolve`: it reaches the core, whose steps floor
    /// (`4 * harmonics + 1 <= steps <= 20_000`,
    /// `validate_with_trajectory`) refuses it by name at run
    /// time. `autonomous == false` is the legacy behaviour
    /// byte-identically (identity, JSON, run ids). Experiments
    /// remain deferred for autonomous runs too (no experiment
    /// surface is wired in this slice; see below).
    ///
    /// Experiments remain HB-trajectory only (deferred
    /// PSS-trajectory experiments): no experiment/measurement
    /// surface is wired to PSS-trajectory PAC runs in this slice,
    /// only the analysis, its bounded PAC summary block, its
    /// summary sweep, and its persisted result set. The summary
    /// sweep is a `k = 0` preview only (`<node>|mag|` signals, the
    /// AC precedent, under the [`MAX_SUMMARY_SIGNALS`] cap); the
    /// persisted result set carries the full sideband contract
    /// (`<node>|sb{k:+}|mag|` for every node and sideband). The
    /// single-point (64 input frequencies), graded work, and
    /// DC-crossing caps are inherited from
    /// [`crate::PacOptions::validate`] and surface as named errors;
    /// the sideband tail ratios are reported, not gated (the spike
    /// S4 decision), in both the PAC and the underlying trajectory
    /// ratios.
    Pac {
        /// LO period in seconds (the trajectory period; on the
        /// autonomous trajectory only the initial-period guess —
        /// the solved period is reported in the summary).
        period: f64,
        /// Number of retained sidebands each way, `H` (1..=10,
        /// enforced by the core PAC validation at run time).
        harmonics: usize,
        /// Named independent source element driven with a unit
        /// phasor in the `k = 0` block. The empty string selects
        /// the first independent source element in the bound
        /// circuit (filled in by `resolve`, like the noise input
        /// source default).
        input_source: String,
        /// First input frequency in hertz.
        start_frequency: f64,
        /// Last input frequency in hertz.
        stop_frequency: f64,
        /// Number of input-frequency points.
        points: usize,
        /// Trajectory selection: `0` = HB trajectory (default);
        /// `n > 0` = PSS shooting trajectory with `n` steps per
        /// period (`4 * harmonics + 1 <= n <= 20_000`, enforced by
        /// the core at run time; see the variant docs).
        trajectory_steps: usize,
        /// Autonomous trajectory selection: `false` = legacy
        /// HB / driven-PSS behaviour, byte-identical run
        /// identity; `true` = autonomous PSS shooting
        /// trajectory ([`PacTrajectory::PssAutonomous`]) at
        /// `trajectory_steps` steps (REQUIRED `> 0` — the core
        /// steps floor refuses `0` by name at run time, unchecked
        /// in `resolve`), where `period` is only the initial
        /// guess and the solved period is reported. See the
        /// variant docs (rho guard, work cap, deferred
        /// experiments).
        autonomous: bool,
    },
    /// Periodic transfer functions (PXF): the PAC sideband block
    /// system solved for several named probe drives about a
    /// periodic steady-state trajectory at the LO period
    /// (`1/period`, exactly as in [`Self::Pac`]) selected by
    /// `trajectory_steps`, for the input
    /// frequencies log-spaced over
    /// `start_frequency..=stop_frequency` (`points` points, through
    /// the core's `ac_frequencies`). One transfer column per probe:
    /// for each named source and each input frequency the response
    /// is solved at the sidebands `f_in + k*f0`, `k = -H..=H` (the
    /// core [`crate::PxfOptions`] cap `H` in `1..=10` applies; on
    /// the HB trajectory the derived sample count
    /// `M = 3 * (2H + 1)` is not stored or folded separately, and
    /// on the PSS trajectory the sample count is
    /// `trajectory_steps`, shared by every probe column).
    ///
    /// Trajectory selection matches [`Self::Pac`]:
    /// `trajectory_steps == 0` selects the harmonic-balance
    /// trajectory ([`PacTrajectory::Hb`], the historical default);
    /// `trajectory_steps > 0` selects the driven-PSS shooting
    /// trajectory ([`PacTrajectory::Pss`] with
    /// `steps_per_period == trajectory_steps`), subject to the
    /// core caps `4 * harmonics + 1 <= trajectory_steps <=
    /// 20_000`. The PSS path admits periodic pulse LO sources the
    /// HB path rejects by name; both behaviours are preserved per
    /// mode. Cost caveat, stated honestly: the PSS trajectory is
    /// one shooting run (finite-difference shooting-Jacobian cost
    /// included) shared by all probes and is NOT counted in the
    /// PXF total block-work cap, so the step count is capped
    /// separately; the spike's measured wall times are on
    /// warmup-converged fixtures, and the finite-difference
    /// shooting cost at large step counts is unmeasured beyond
    /// those fixtures.
    ///
    /// Autonomous selection matches [`Self::Pac`]: `autonomous
    /// == true` (with `trajectory_steps > 0`, required) selects
    /// [`PacTrajectory::PssAutonomous`] — `period` is only the
    /// initial-period GUESS, the core solves for the period, and
    /// the solved period echoes in the summary's `period` field
    /// (from `solution.period`). No new summary/JSON keys (the
    /// trajectory JSON reads `"trajectory":"pss-autonomous"`);
    /// the core rho guard (`rho >= 3e-2` at the SOLVED harmonics,
    /// named) and the trajectory work cap
    /// `(n + 2) * steps <= 200_000` apply, and
    /// `autonomous == true` with `trajectory_steps == 0` is
    /// refused by name by the core steps floor at run time (not
    /// pre-checked in `resolve`). `autonomous == false` is
    /// legacy byte-identically. Experiments remain deferred for
    /// autonomous runs too.
    ///
    /// Experiments remain HB-trajectory only (deferred
    /// PSS-trajectory experiments): no experiment/measurement
    /// surface is wired to PSS-trajectory PXF runs in this slice,
    /// only the analysis, its bounded PXF summary block, its
    /// summary sweep, and its persisted result set. The summary
    /// sweep is a first-probe, `k = 0` preview only (`<node>|mag|`
    /// signals for the first probe in list order, the PAC preview
    /// contract, under the [`MAX_SUMMARY_SIGNALS`] cap); the
    /// persisted result set carries the full contract
    /// (`{probe}|<node>|sb{k:+}|mag|` for every probe, node, and
    /// sideband). There is no default probe: `input_sources` must
    /// name 1..=8 distinct independent sources (the core
    /// [`crate::PxfOptions::validate`] rules, surfacing as named
    /// runtime errors), with at most 64 input frequencies per
    /// probe, a graded TOTAL work cap
    /// (`probes * points * block^3` against the PAC budget), and
    /// the DC-crossing rejection inherited from PAC. The cost
    /// model, stated honestly: one trajectory (HB, or one PSS
    /// shooting run when `trajectory_steps > 0`) plus
    /// `probes * points` dense LU point solves, with no multi-RHS
    /// or factorization reuse across probes (the core re-solves by
    /// LU per probe/frequency pair). The sideband tail ratios are
    /// reported, not gated (the spike S4 decision), in both the
    /// PXF and the underlying trajectory ratios.
    Pxf {
        /// LO period in seconds (the trajectory period; on the
        /// autonomous trajectory only the initial-period guess —
        /// the solved period is reported in the summary).
        period: f64,
        /// Number of retained sidebands each way, `H` (1..=10,
        /// enforced by the core PXF validation at run time).
        harmonics: usize,
        /// Named independent source elements, each driven in turn
        /// with a unit phasor in the `k = 0` block, in list order:
        /// one transfer column (and one persisted signal-name
        /// probe segment) per entry. Between 1 and 8 distinct
        /// non-blank names; there is no default, so an empty list
        /// is rejected by name by the core validation at run time.
        input_sources: Vec<String>,
        /// First input frequency in hertz.
        start_frequency: f64,
        /// Last input frequency in hertz.
        stop_frequency: f64,
        /// Number of input-frequency points (per probe).
        points: usize,
        /// Trajectory selection: `0` = HB trajectory (default);
        /// `n > 0` = PSS shooting trajectory with `n` steps per
        /// period (`4 * harmonics + 1 <= n <= 20_000`, enforced by
        /// the core at run time; see the variant docs).
        trajectory_steps: usize,
        /// Autonomous trajectory selection: `false` = legacy
        /// HB / driven-PSS behaviour, byte-identical run
        /// identity; `true` = autonomous PSS shooting
        /// trajectory ([`PacTrajectory::PssAutonomous`]) at
        /// `trajectory_steps` steps (REQUIRED `> 0` — core steps
        /// floor refuses `0` by name at run time, unchecked in
        /// `resolve`), where `period` is only the initial guess
        /// and the solved period is reported. See the variant
        /// docs.
        autonomous: bool,
    },
    /// Periodic noise (PNoise): the one-sided output noise power
    /// density (V^2/Hz) at `output_node` about a periodic
    /// steady-state trajectory at the LO period (`1/period`,
    /// exactly as in [`Self::Pac`]) selected by
    /// `trajectory_steps`, for the output frequencies log-spaced
    /// over `start_frequency..=stop_frequency` (`points` points,
    /// through the core's `ac_frequencies`).
    ///
    /// Full mode is enabled by WG evidence: the density carried
    /// by the summary sweep and the persisted result set is the
    /// core's full density (all cyclostationary cross terms; see
    /// [`crate::pnoise`]), while the diagonal density and the
    /// per-frequency cross-term fraction remain available in the
    /// core [`crate::PnoiseSolution`]; the summary block carries
    /// the maximum cross-term fraction. Flicker noise is
    /// included (the phase-1-stipulated POST convention in the
    /// core, exactly as OP noise has long run it at the default
    /// `KF`): the core is handed `NoiseParameters::default()`
    /// unmodified (`flicker_kf = 1e-25`, `flicker_af = 1`,
    /// `gamma = 2/3`, default oxide capacitance), so a surface
    /// PNoise run carries the same flicker-inclusive densities
    /// OP noise would at those parameters, with `gamma`
    /// consumed by the core as the MOSFET thermal prefactor.
    /// Capacitors, inductors, and Verilog-A instances are
    /// excluded by name (noiseless here, exactly as in OP
    /// noise); the included classes are resistors and MOSFETs
    /// (Level-1 and BSIM4-subset thermal, plus Level-1/BSIM4
    /// flicker at `KF > 0`) and Shockley diodes
    /// (shot+thermal). The parameters' `temperature_k` is
    /// validated but superseded inside the core by the
    /// circuit's effective (HB-context) temperature for every
    /// `4 k T` prefactor (the documented spike semantics, as
    /// before), so a circuit temperature corner still applies
    /// through the core; it is NOT folded into the run
    /// identity (the circuit temperature itself folds through
    /// the shared `temperature:` line in `run_input_text`
    /// when a request temperature is present).
    ///
    /// Identity (breaking change for PNoise arm runs only,
    /// loudly intended): the flicker parameters fold into the
    /// run identity ONLY when `flicker_kf > 0` (presence-keyed
    /// like temperature), as the token
    /// ` flicker kf=0.0000000000000000000000001 af=1 gamma=0.6666666666666666 cox=0.017265666234960002`
    /// appended after the `points=`/trajectory position (see
    /// `pnoise_flicker_identity`); `gamma` folds only inside
    /// that same `KF > 0` token, and `AF`/`Cox` are inert at
    /// `KF = 0`. The arm always passes the default parameters
    /// now, so the token is always present for arm runs.
    /// Legacy `KF = 0`-pinned-era persisted runs are
    /// unaffected on read: the result store deserializes the
    /// manifest `run_id` verbatim from the stored record
    /// (`icstudio-results` `ResultCodec::deserialize`) and no
    /// code recomputes a persisted run's identity on read
    /// (`run_identity` is called only in `run_bound` for a
    /// fresh run). A fresh PNoise run recomputed today
    /// therefore gets a new run id (and flicker-inclusive
    /// densities at low frequencies); persisted manifests
    /// are read exactly as stored.
    ///
    /// Trajectory selection matches [`Self::Pac`]:
    /// `trajectory_steps == 0` selects the harmonic-balance
    /// trajectory ([`PacTrajectory::Hb`]); `trajectory_steps > 0`
    /// selects the driven-PSS shooting trajectory
    /// ([`PacTrajectory::Pss`] with
    /// `steps_per_period == trajectory_steps`), subject to the
    /// core caps `4 * harmonics + 1 <= trajectory_steps <=
    /// 20_000`. Cost is one adjoint LU per output point — PAC
    /// per point, with no noise-source multiplier — plus one
    /// shared trajectory (HB, or one PSS shooting run), and —
    /// with input referral on (below) — one additional forward
    /// PXF LU per output point. The caps inherited from
    /// [`crate::PnoiseOptions::validate`] (at most 64 output
    /// frequencies, the graded work cap `points * block^3`
    /// (times `2` with referral on) with no source multiplier,
    /// and the DC-crossing rejection) surface as named runtime
    /// errors.
    ///
    /// Autonomous selection matches [`Self::Pac`]:
    /// `autonomous == true` (with `trajectory_steps > 0`,
    /// required) selects [`PacTrajectory::PssAutonomous`] —
    /// `period` is only the initial-period GUESS, the core
    /// solves for the period, and the solved period echoes in
    /// the summary's `period` field (from `solution.period`).
    /// No new summary/JSON keys (the trajectory JSON reads
    /// `"trajectory":"pss-autonomous"`); the core rho guard
    /// (`rho >= 3e-2` at the SOLVED harmonics, named) and the
    /// trajectory work cap `(n + 2) * steps <= 200_000` apply,
    /// and `autonomous == true` with `trajectory_steps == 0` is
    /// refused by name by the core steps floor at run time (not
    /// pre-checked in `resolve`). Autonomous composes with input
    /// referral (below): the derived-axis guard is then applied
    /// at the SOLVED `f0` in the core (`PNoise conversion
    /// autonomous`), before the output-axis guard.
    /// `autonomous == false` is legacy byte-identically.
    /// Experiments remain deferred for autonomous runs too.
    ///
    /// Input referral (phase-2 surface of the landed D1 core
    /// pair; see the core module docs in [`crate::pnoise`]):
    /// `input_source = Some(p)` with `conversion_sideband = κ`
    /// additionally reports, at every output frequency
    /// `f_out`, the pair-referred density
    /// `S_out^full(f_out) / |G_{p,κ}(f_in)|^2` over the derived
    /// input axis `f_in = f_out - κ*f0` (`f0 = 1/period`), where
    /// `G_{p,κ}` is the PXF forward transfer from the named
    /// independent-source probe `p`. This is a single
    /// SSB-style attribution of the FULL output density to the
    /// named `(p, κ)` pair — not a per-noise-source and not a
    /// per-sideband spectrum (there is no diagonal referred
    /// density). `input_source = None` (requiring `κ = 0` in
    /// the core) is referral off: legacy densities
    /// bit-identically, identity and summary JSON byte-identical
    /// to the pre-referral form. The referred values are
    /// reported only for positive output frequencies — the
    /// phase-1 restriction inherited from the core: `f_out > 0`
    /// (sweep validation) together with the derived `f_in > 0`
    /// and DC-crossing checks on the derived axis, so no
    /// negative-frequency conversion is ever formed. A blank
    /// `Some(..)` probe passes this layer unchanged (surfaces
    /// trim/omit instead) and is refused by name by the core;
    /// a named probe that is not an independent source of the
    /// bound circuit is refused by `resolve` in the PAC voice
    /// (`unknown independent source '<name>'`).
    ///
    /// Experiments measure PNoise density (HB-trajectory only;
    /// PSS-trajectory experiments are deferred, as in PAC) and
    /// gain NO referral arguments in this phase (referral
    /// experiments are deferred, like PSS-trajectory
    /// experiments). The empty `output_node` selects the first
    /// non-ground node (filled in by `resolve`, mirroring the
    /// noise output-node default; see [`Analysis::resolve`]).
    Pnoise {
        /// LO period in seconds (the trajectory period; on the
        /// autonomous trajectory only the initial-period guess —
        /// the solved period is reported in the summary).
        period: f64,
        /// Number of retained sidebands each way, `H` (1..=10,
        /// enforced by the core PNoise validation at run time).
        harmonics: usize,
        /// Named output node whose noise density is reported. The
        /// empty string selects the first non-ground node of the
        /// bound circuit (filled in by `resolve`, mirroring the
        /// noise output-node `None` default in `String` form, as
        /// PAC's empty `input_source` selects the first source).
        output_node: String,
        /// First output frequency in hertz.
        start_frequency: f64,
        /// Last output frequency in hertz.
        stop_frequency: f64,
        /// Number of output-frequency points.
        points: usize,
        /// Trajectory selection: `0` = HB trajectory (default);
        /// `n > 0` = PSS shooting trajectory with `n` steps per
        /// period (`4 * harmonics + 1 <= n <= 20_000`, enforced by
        /// the core at run time; see the variant docs).
        trajectory_steps: usize,
        /// Input-referral probe: the named independent source
        /// element `p` of the bound circuit (filled in / checked
        /// by `resolve` — a non-blank name must exist there, a
        /// blank `Some(..)` passes through to the core's named
        /// blank-probe refusal), or `None` for referral off (the
        /// legacy behaviour). See the variant docs.
        input_source: Option<String>,
        /// Conversion sideband `κ` paired with `input_source`
        /// (`|κ| <= harmonics`, enforced by the core; nonzero
        /// requires `input_source = Some(..)`). With referral
        /// off it must be `0`. See the variant docs.
        conversion_sideband: i32,
        /// Autonomous trajectory selection: `false` = legacy
        /// HB / driven-PSS behaviour, byte-identical run
        /// identity; `true` = autonomous PSS shooting
        /// trajectory ([`PacTrajectory::PssAutonomous`]) at
        /// `trajectory_steps` steps (REQUIRED `> 0` — core steps
        /// floor refuses `0` by name at run time, unchecked in
        /// `resolve`), where `period` is only the initial guess
        /// and the solved period is reported. Composes with
        /// input referral (derived-axis rho guard at the solved
        /// `f0`). See the variant docs.
        autonomous: bool,
    },
    /// Small-signal noise sweep at the operating point.
    Noise {
        /// First frequency in hertz.
        start_frequency: f64,
        /// Last frequency in hertz.
        stop_frequency: f64,
        /// Number of frequency points.
        points: usize,
        /// Output node; `None` selects the first non-ground node.
        output_node: Option<String>,
        /// Input source for the input-referred noise; `None` selects the
        /// first independent source.
        input_source: Option<String>,
    },
}

impl Analysis {
    /// Stable analysis name used in run ids and manifests (`op`, `dc`, `ac`).
    pub fn name(&self) -> &'static str {
        match self {
            Analysis::Op => "op",
            Analysis::Dc { .. } => "dc",
            Analysis::Tran { .. } => "tran",
            Analysis::Pss { .. } => "pss",
            Analysis::PssAutonomous { .. } => "pss-auto",
            Analysis::Hb { .. } => "hb",
            Analysis::Ac { .. } => "ac",
            Analysis::Pac { .. } => "pac",
            Analysis::Pxf { .. } => "pxf",
            Analysis::Pnoise { .. } => "pnoise",
            Analysis::Noise { .. } => "noise",
        }
    }

    /// The analysis parameters folded into the run identity.
    fn identity_text(&self) -> String {
        match self {
            Analysis::Op => String::new(),
            Analysis::Dc {
                source,
                start,
                stop,
                step,
            } => format!(
                "analysis: dc source={source} start={} stop={} step={}\n",
                canonical_number(*start),
                canonical_number(*stop),
                canonical_number(*step)
            ),
            Analysis::Tran {
                time_step,
                stop_time,
            } => format!(
                "analysis: tran time-step={} stop-time={}\n",
                canonical_number(*time_step),
                canonical_number(*stop_time)
            ),
            Analysis::Pss { period, time_step } => format!(
                "analysis: pss period={} time-step={}\n",
                canonical_number(*period),
                canonical_number(*time_step)
            ),
            Analysis::PssAutonomous {
                initial_period,
                steps_per_period,
            } => format!(
                "analysis: pss-auto initial-period={} steps={}\n",
                canonical_number(*initial_period),
                steps_per_period
            ),
            Analysis::Hb { period, harmonics } => format!(
                "analysis: hb period={} harmonics={harmonics}\n",
                canonical_number(*period)
            ),
            Analysis::Ac {
                start_frequency,
                stop_frequency,
                points,
            } => format!(
                "analysis: ac start={} stop={} points={points}\n",
                canonical_number(*start_frequency),
                canonical_number(*stop_frequency)
            ),
            Analysis::Pac {
                period,
                harmonics,
                input_source,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            } => format!(
                "analysis: pac period={} harmonics={harmonics} input={input_source} \
                 start={} stop={} points={points}{}{}\n",
                canonical_number(*period),
                canonical_number(*start_frequency),
                canonical_number(*stop_frequency),
                pac_trajectory_identity(*trajectory_steps),
                pac_autonomous_identity(*autonomous)
            ),
            Analysis::Pxf {
                period,
                harmonics,
                input_sources,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            } => format!(
                "analysis: pxf period={} harmonics={harmonics} inputs={} \
                 start={} stop={} points={points}{}{}\n",
                canonical_number(*period),
                pxf_identity_sources(input_sources),
                canonical_number(*start_frequency),
                canonical_number(*stop_frequency),
                pac_trajectory_identity(*trajectory_steps),
                pac_autonomous_identity(*autonomous)
            ),
            Analysis::Pnoise {
                period,
                harmonics,
                output_node,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                input_source,
                conversion_sideband,
                autonomous,
            } => format!(
                "analysis: pnoise period={} harmonics={harmonics} output={output_node} \
                 start={} stop={} points={points}{}{}{}{}\n",
                canonical_number(*period),
                canonical_number(*start_frequency),
                canonical_number(*stop_frequency),
                pac_trajectory_identity(*trajectory_steps),
                pac_autonomous_identity(*autonomous),
                pnoise_flicker_identity(&NoiseParameters::default()),
                pnoise_referral_identity(input_source.as_deref(), *conversion_sideband)
            ),
            Analysis::Noise {
                start_frequency,
                stop_frequency,
                points,
                output_node,
                input_source,
            } => format!(
                "analysis: noise start={} stop={} points={points} output={} input={}\n",
                canonical_number(*start_frequency),
                canonical_number(*stop_frequency),
                output_node.as_deref().unwrap_or("-"),
                input_source.as_deref().unwrap_or("-")
            ),
        }
    }

    /// Fills in the defaults that need the loaded circuit: the noise output
    /// node (the first non-ground node) and input source (the first
    /// independent source), the PAC input source (an empty
    /// `input_source` selects the first independent source), and the
    /// PNoise output node (an empty `output_node` selects the first
    /// non-ground node — the noise output-node default in the
    /// `String` form this variant carries, as PAC's empty
    /// `input_source` is the noise input-source default in `String`
    /// form), the PNoise referral probe (a non-blank
    /// `Some(..)` probe must name an independent source of the
    /// bound circuit — the PAC check, in the noise voice —
    /// while `None` is referral off untouched and a blank
    /// `Some(..)` passes through to the core's named
    /// blank-probe refusal; see [`resolve_pnoise_input_source`]),
    /// and
    /// rejects names the circuit does not have. PXF has no default:
    /// each non-blank named probe must name an independent source of
    /// the bound circuit (the PAC check per source, in the noise
    /// voice), while the empty list and blank entries pass through
    /// unchanged so the core PXF validation surfaces its named
    /// errors for them at run time. The autonomous selection
    /// (`autonomous`) passes through untouched for
    /// PAC/PXF/PNoise: in particular `autonomous == true` with
    /// `trajectory_steps == 0` is NOT refused here — the core
    /// steps floor owns that named refusal at run time.
    ///
    /// Every surface goes through this, so an omitted default and an explicit
    /// value produce the same analysis, and therefore the same run id.
    fn resolve(&self, circuit: &Circuit) -> Result<Analysis, SimulationError> {
        match self {
            Analysis::Dc {
                source,
                start,
                stop,
                step,
            } => Ok(Analysis::Dc {
                source: resolve_independent_source_name(circuit, source)?,
                start: *start,
                stop: *stop,
                step: *step,
            }),
            Analysis::Pac {
                period,
                harmonics,
                input_source,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            } => Ok(Analysis::Pac {
                period: *period,
                harmonics: *harmonics,
                input_source: resolve_pac_input_source(circuit, input_source)?,
                start_frequency: *start_frequency,
                stop_frequency: *stop_frequency,
                points: *points,
                trajectory_steps: *trajectory_steps,
                autonomous: *autonomous,
            }),
            Analysis::Pxf {
                period,
                harmonics,
                input_sources,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            } => Ok(Analysis::Pxf {
                period: *period,
                harmonics: *harmonics,
                input_sources: resolve_pxf_input_sources(circuit, input_sources)?,
                start_frequency: *start_frequency,
                stop_frequency: *stop_frequency,
                points: *points,
                trajectory_steps: *trajectory_steps,
                autonomous: *autonomous,
            }),
            Analysis::Pnoise {
                period,
                harmonics,
                output_node,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                input_source,
                conversion_sideband,
                autonomous,
            } => Ok(Analysis::Pnoise {
                period: *period,
                harmonics: *harmonics,
                output_node: resolve_pnoise_output_node(circuit, output_node)?,
                start_frequency: *start_frequency,
                stop_frequency: *stop_frequency,
                points: *points,
                trajectory_steps: *trajectory_steps,
                input_source: resolve_pnoise_input_source(circuit, input_source)?,
                conversion_sideband: *conversion_sideband,
                autonomous: *autonomous,
            }),
            Analysis::Noise {
                start_frequency,
                stop_frequency,
                points,
                output_node,
                input_source,
            } => {
                let output_node = match output_node {
                    Some(node) => node.clone(),
                    None => circuit.node_names().get(1).cloned().ok_or_else(|| {
                        SimulationError::runtime("noise analysis needs a non-ground node")
                    })?,
                };
                if !circuit.node_names().contains(&output_node) {
                    return Err(SimulationError::runtime(format!(
                        "unknown output node '{output_node}'"
                    )));
                }
                let input_source = match input_source {
                    Some(source) => resolve_independent_source_name(circuit, source)?,
                    None => circuit
                        .elements()
                        .iter()
                        .filter_map(independent_source_name)
                        .next()
                        .map(str::to_string)
                        .ok_or_else(|| {
                            SimulationError::runtime("noise analysis needs an independent source")
                        })?,
                };
                Ok(Analysis::Noise {
                    start_frequency: *start_frequency,
                    stop_frequency: *stop_frequency,
                    points: *points,
                    output_node: Some(output_node),
                    input_source: Some(input_source),
                })
            }
            _ => Ok(self.clone()),
        }
    }
}

/// The PAC input source of a bound circuit: `input_source` when it
/// names an independent source element, or — when it is empty (the
/// documented default, mirroring the noise `input_source` default
/// in [`Analysis::resolve`]) — the first independent source element
/// in element order. Every failure is a named runtime error in the
/// noise voice: no independent source at all, or a name that is not
/// an independent source element.
fn independent_source_name(element: &Element) -> Option<&str> {
    match element {
        Element::VoltageSource { name, .. } | Element::CurrentSource { name, .. } => {
            Some(name.as_str())
        }
        _ => None,
    }
}

fn bare_instance_matches(element_name: &str, requested: &str, case_insensitive: bool) -> bool {
    let eq = |a: &str, b: &str| {
        if case_insensitive {
            a.eq_ignore_ascii_case(b)
        } else {
            a == b
        }
    };
    let ends_with = |s: &str, suffix: &str| {
        if case_insensitive {
            s.len() >= suffix.len()
                && s.is_char_boundary(s.len() - suffix.len())
                && s[s.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        } else {
            s.ends_with(suffix)
        }
    };
    let v_prefixed = format!("V_{requested}");
    let i_prefixed = format!("I_{requested}");
    let suffix_underscore = format!("_{requested}");
    let suffix_slash = format!("/{requested}");
    let stripped = element_name
        .split_once('_')
        .map_or(element_name, |(_, rest)| rest);
    eq(element_name, &v_prefixed)
        || eq(element_name, &i_prefixed)
        || eq(stripped, requested)
        || ends_with(element_name, &suffix_underscore)
        || ends_with(element_name, &suffix_slash)
}

/// Resolves an independent source name against `circuit` in priority order:
/// exact netlist element name (`V_VIN`), exact bare schematic instance/path
/// (`VIN` -> `V_VIN`/`I_VIN` or `/VIN`), unique case-insensitive element name,
/// and unique case-insensitive bare instance/path.
fn resolve_independent_source_name(
    circuit: &Circuit,
    requested: &str,
) -> Result<String, SimulationError> {
    let names: Vec<&str> = circuit
        .elements()
        .iter()
        .filter_map(independent_source_name)
        .collect();
    if let Some(&exact) = names.iter().find(|&&name| name == requested) {
        return Ok(exact.to_string());
    }
    let exact_bare: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| bare_instance_matches(name, requested, false))
        .collect();
    match exact_bare.as_slice() {
        [only] => return Ok((*only).to_string()),
        many if !many.is_empty() => {
            return Err(SimulationError::runtime(format!(
                "ambiguous independent source '{requested}'; matches: {}",
                many.join(", ")
            )));
        }
        _ => {}
    }
    let ci_exact: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| name.eq_ignore_ascii_case(requested))
        .collect();
    match ci_exact.as_slice() {
        [only] => return Ok((*only).to_string()),
        many if !many.is_empty() => {
            return Err(SimulationError::runtime(format!(
                "ambiguous independent source '{requested}'; matches: {}",
                many.join(", ")
            )));
        }
        _ => {}
    }
    let ci_bare: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| bare_instance_matches(name, requested, true))
        .collect();
    match ci_bare.as_slice() {
        [only] => Ok((*only).to_string()),
        many if !many.is_empty() => Err(SimulationError::runtime(format!(
            "ambiguous independent source '{requested}'; matches: {}",
            many.join(", ")
        ))),
        _ => Err(SimulationError::runtime(format!(
            "unknown independent source '{requested}'"
        ))),
    }
}

fn resolve_pac_input_source(
    circuit: &Circuit,
    input_source: &str,
) -> Result<String, SimulationError> {
    if input_source.trim().is_empty() {
        return circuit
            .elements()
            .iter()
            .filter_map(independent_source_name)
            .next()
            .map(str::to_string)
            .ok_or_else(|| SimulationError::runtime("pac analysis needs an independent source"));
    }
    resolve_independent_source_name(circuit, input_source)
}

/// The PXF probe sources of a bound circuit: the named list passed
/// through unchanged (there is NO default probe in PXF, unlike PAC —
/// the core spike requires 1..=8 named probes), checked per source
/// exactly as [`resolve_pac_input_source`] checks its single source:
/// every non-blank entry must name an independent source element of
/// the bound circuit (typed instance names and flattened bound
/// names alike — entry points resolve before dispatch against the
/// bound circuit, and the `run_bound` PXF arm resolves again so a
/// direct caller gets the same check). An unknown or non-source name
/// is the same named runtime error PAC and noise use
/// (`unknown independent source '<name>'`).
///
/// The list-shape rules are deliberately NOT checked here, so their
/// named errors surface from the core [`PxfOptions::validate`] (as
/// runtime simulation errors) inside `periodic_pxf`: an empty list,
/// a blank entry, more than 8 probes, and duplicate probes pass
/// through this helper unchanged and are rejected there by name.
/// Blank entries are skipped by the per-source existence check for
/// the same reason (there is no first-source default to fill them).
fn resolve_pxf_input_sources(
    circuit: &Circuit,
    input_sources: &[String],
) -> Result<Vec<String>, SimulationError> {
    let mut resolved = Vec::with_capacity(input_sources.len());
    for source in input_sources {
        // No defaulting: a blank entry is left for the core PXF
        // validation, which names it by index.
        if source.trim().is_empty() {
            resolved.push(source.clone());
            continue;
        }
        resolved.push(resolve_independent_source_name(circuit, source)?);
    }
    Ok(resolved)
}

/// The PNoise output node of a bound circuit: `output_node` when it
/// names a circuit node, or — when it is empty or blank (the
/// documented default) — the first non-ground node in circuit node
/// order. This mirrors the landed noise output-node resolve in
/// `String` form (noise carries `Option<String>`: `None` selects
/// `circuit.node_names().get(1)`, exactly the first non-ground
/// node, and `Some(name)` is kept), with the same named runtime
/// errors in the noise voice, adapted only by the analysis name:
/// `pnoise analysis needs a non-ground node` when the circuit has
/// no non-ground node at all, and `unknown output node '<name>'`
/// when the name is not a circuit node. The landed noise error
/// carries no available-node list, and neither does this one.
/// Entry points resolve before dispatch, and the `run_bound`
/// PNoise arm resolves again so a direct caller gets the same
/// default and the same rejection.
fn resolve_pnoise_output_node(
    circuit: &Circuit,
    output_node: &str,
) -> Result<String, SimulationError> {
    let resolved =
        if output_node.trim().is_empty() {
            circuit.node_names().get(1).cloned().ok_or_else(|| {
                SimulationError::runtime("pnoise analysis needs a non-ground node")
            })?
        } else {
            output_node.to_string()
        };
    if !circuit.node_names().contains(&resolved) {
        return Err(SimulationError::runtime(format!(
            "unknown output node '{resolved}'"
        )));
    }
    Ok(resolved)
}

/// The PNoise referral probe of a bound circuit: `None` (referral
/// off) passes through untouched, and a non-blank `Some(p)`
/// passes through (as the bound element name the resolved
/// analysis stores) only when `p` names an independent source
/// element of the circuit — checked exactly as
/// [`resolve_pac_input_source`] checks its single source, in the
/// same runtime voice (`unknown independent source '<name>'`
/// for an unknown or non-source name). Unlike PAC there is NO
/// default probe: a blank/whitespace `Some(..)` also passes
/// through unchanged (the PXF blank-entry precedent in
/// [`resolve_pxf_input_sources`]), so the core
/// [`PnoiseOptions::validate`] surfaces its named blank-probe
/// refusal at run time; surfaces trim/omit instead of relying
/// on this. Entry points resolve before dispatch against the
/// bound circuit, and the `run_bound` PNoise arm resolves again
/// so a direct caller gets the same check, and the probe name
/// stored here is the bound name the arm hands to the core
/// options.
///
/// [`PnoiseOptions::validate`]: crate::PnoiseOptions::validate
fn resolve_pnoise_input_source(
    circuit: &Circuit,
    input_source: &Option<String>,
) -> Result<Option<String>, SimulationError> {
    let Some(source) = input_source else {
        return Ok(None);
    };
    // No defaulting: a blank probe is left for the core PNoise
    // validation, which names it.
    if source.trim().is_empty() {
        return Ok(Some(source.clone()));
    }
    resolve_independent_source_name(circuit, source).map(Some)
}

/// The PAC/PXF trajectory selection as folded into the run identity
/// (see [`Analysis::identity_text`]): `""` for `trajectory_steps ==
/// 0` (the HB trajectory — byte-identical legacy identity, so every
/// pre-trajectory PAC/PXF run id is preserved), and
/// `" trajectory=pss steps=<n>"` for `trajectory_steps > 0` (the PSS
/// shooting trajectory), appended after the `points=<n>` field and
/// before the closing newline — e.g. a PSS PAC fold ends
/// `points=2 trajectory=pss steps=2000\n`.
fn pac_trajectory_identity(trajectory_steps: usize) -> String {
    if trajectory_steps == 0 {
        String::new()
    } else {
        format!(" trajectory=pss steps={trajectory_steps}")
    }
}

/// The autonomous-trajectory selection as folded into the run
/// identity (see [`Analysis::identity_text`]): `""` for
/// `autonomous == false` (byte-identical legacy identity on
/// every PAC/PXF/PNoise run), and `" autonomous"` for
/// `autonomous == true`, appended AFTER the trajectory-steps
/// token ([`pac_trajectory_identity`]) and BEFORE the
/// flicker/referral tokens (PNoise) — e.g. an autonomous PSS
/// PAC fold ends `points=2 trajectory=pss steps=2000 autonomous\n`,
/// an autonomous HB-steps-`0` fold ends `points=2 autonomous\n`
/// (refused by the core steps floor at run time; the identity
/// is still definable), and an autonomous PNoise fold reads
/// `... steps=2000 autonomous flicker kf=... input=<p> sb=<k>\n`.
fn pac_autonomous_identity(autonomous: bool) -> &'static str {
    if autonomous { " autonomous" } else { "" }
}

/// The PNoise flicker parameters as folded into the run identity
/// (see [`Analysis::identity_text`]), presence-keyed on
/// `flicker_kf > 0` exactly like the temperature fold: `""` at
/// `KF == 0` (the legacy `KF = 0`-pinned-era PNoise identity
/// text, byte-identical), and at `KF > 0` the token
/// ` flicker kf=<canonical> af=<canonical> gamma=<canonical> cox=<canonical>`
/// (each `<canonical>` via [`canonical_number`]), appended after
/// the `points=`/trajectory position and before the closing
/// newline. `gamma` folds ONLY inside this `KF > 0` token:
/// gamma affects even `KF = 0` thermal densities, but the legacy
/// surface runs used the default gamma implicitly and unfolded,
/// so folding it unconditionally would needlessly break their
/// identity shape; `AF` and `Cox` are inert at `KF = 0` and fold
/// under the same condition. `temperature_k` is NOT folded here:
/// the core validates it but supersedes it with the circuit's
/// effective temperature, and that circuit temperature already
/// folds through the shared `temperature:` line in
/// `run_input_text` when a request temperature is present.
///
/// There is no flicker field on [`Analysis::Pnoise`]: the
/// `run_bound` arm always passes [`NoiseParameters::default()`]
/// (its `KF = 1e-25 > 0`), so `identity_text` folds this helper
/// at the defaults and the token is always present for arm
/// runs. That is a breaking identity change for fresh PNoise
/// runs only; persisted legacy manifests are read verbatim
/// (see the variant docs).
fn pnoise_flicker_identity(noise: &NoiseParameters) -> String {
    if noise.flicker_kf > 0.0 {
        format!(
            " flicker kf={} af={} gamma={} cox={}",
            canonical_number(noise.flicker_kf),
            canonical_number(noise.flicker_af),
            canonical_number(noise.gamma),
            canonical_number(noise.oxide_capacitance)
        )
    } else {
        String::new()
    }
}

/// Per-device flicker card overrides as folded into the run
/// identity by `run_bound` (the only caller): `""` for every
/// analysis other than [`Analysis::Noise`] / [`Analysis::Pnoise`]
/// (flicker cards cannot affect OP/AC/DC results, so those runs
/// keep their legacy identity byte-identically), and `""` for
/// noise analyses whose circuit carries no card override anywhere
/// (byte-identical legacy identity for every analysis). Otherwise
/// one line per card-carrying MOSFET, sorted by instance name
/// (order-stable regardless of element order), appended after the
/// existing identity text (after the PNoise flicker token, which
/// sits inside the analysis line above):
///
/// ```text
/// flickerCards <name>:kf=<v>,af=<v>\n
/// ```
///
/// with each `<v>` via [`canonical_number`] for a `Some` field and
/// `-` for a `None` field, so the override folds per-field
/// independently: `KF`-only, `AF`-only, and both-field cards all
/// fold distinctly, and a device with no `Some` field emits no
/// line. BSIM4-subset devices fold exactly like Level-1 devices
/// (their card fields are programmatic only; see the models crate).
fn flicker_card_identity(circuit: &Circuit, analysis: &Analysis) -> String {
    if !matches!(analysis, Analysis::Noise { .. } | Analysis::Pnoise { .. }) {
        return String::new();
    }
    let mut cards: Vec<(&String, Option<f64>, Option<f64>)> = Vec::new();
    for element in circuit.elements() {
        match element {
            Element::Mosfet { name, model, .. }
                if model.flicker_kf.is_some() || model.flicker_af.is_some() =>
            {
                cards.push((name, model.flicker_kf, model.flicker_af));
            }
            Element::Bsim4Mosfet { name, card, .. }
                if card.flicker_kf.is_some() || card.flicker_af.is_some() =>
            {
                cards.push((name, card.flicker_kf, card.flicker_af));
            }
            _ => {}
        }
    }
    if cards.is_empty() {
        return String::new();
    }
    cards.sort_by(|left, right| left.0.cmp(right.0));
    let mut text = String::new();
    for (name, kf, af) in cards {
        let kf = kf.map_or("-".to_string(), canonical_number);
        let af = af.map_or("-".to_string(), canonical_number);
        text.push_str(&format!("flickerCards {name}:kf={kf},af={af}\n"));
    }
    text
}

/// The PNoise input-referral pair as folded into the run identity
/// (see [`Analysis::identity_text`]), presence-keyed on
/// `input_source.is_some()`: `""` when referral is off (`None`,
/// whatever `conversion_sideband` carries — the legacy PNoise
/// identity text, byte-identical), and at `Some(p)` the token
/// ` input=<p> sb=<κ>` (probe name verbatim, `<κ>` as a plain
/// signed decimal, so the carrier reads `sb=0`), appended
/// AFTER the flicker token (itself after the
/// points/trajectory position) and before the closing newline
/// — e.g. a referral-on HB fold ends
/// `... gamma=0.6666666666666666 cox=0.017265666234960002 input=VLO sb=0\n`.
/// Presence-keyed (not value-keyed), so `κ = 0` with a probe
/// still folds the token and distinguishes that run from the
/// referral-off run at the same fields.
fn pnoise_referral_identity(input_source: Option<&str>, conversion_sideband: i32) -> String {
    match input_source {
        Some(source) => format!(" input={source} sb={conversion_sideband}"),
        None => String::new(),
    }
}

/// The PAC/PXF [`PacTrajectory`] a `trajectory_steps` selection maps
/// to in `run_bound`: `0` is [`PacTrajectory::Hb`], any positive
/// count is [`PacTrajectory::Pss`] with that `steps_per_period`.
/// The core caps (`4H + 1 <= steps <= 20_000`) are enforced by
/// [`PacTrajectory::validate`] inside the core entry points and
/// surface as runtime simulation errors; this mapping itself never
/// rejects.
fn pac_trajectory_for_steps(trajectory_steps: usize) -> PacTrajectory {
    if trajectory_steps == 0 {
        PacTrajectory::Hb
    } else {
        PacTrajectory::Pss {
            steps_per_period: trajectory_steps,
        }
    }
}

/// The trajectory a `(trajectory_steps, autonomous)` selection
/// maps to in `run_bound`: `autonomous == true` is
/// [`PacTrajectory::PssAutonomous`] with
/// `steps_per_period == trajectory_steps` (the `period` carried
/// in the core options is then only the initial-period guess;
/// the solved period echoes in the solution); otherwise the
/// legacy [`pac_trajectory_for_steps`] mapping. No step count
/// is pre-checked here or in `resolve`: `autonomous == true`
/// with `trajectory_steps == 0` maps to
/// `PssAutonomous { steps_per_period: 0 }` and the core's
/// `validate_with_trajectory` steps floor refuses it by name
/// at run time (the core owns that refusal).
fn pac_trajectory_for(trajectory_steps: usize, autonomous: bool) -> PacTrajectory {
    if autonomous {
        PacTrajectory::PssAutonomous {
            steps_per_period: trajectory_steps,
        }
    } else {
        pac_trajectory_for_steps(trajectory_steps)
    }
}

/// The trajectory keys of a PAC/PXF/PNoise summary JSON block,
/// appended after `hbTailRatio` (and before the block's closing
/// brace) ONLY on the PSS paths: for [`PacTrajectory::Pss`] this
/// is
/// `,"trajectory":"pss","trajectorySteps":<n>,"trajectoryPhaseTime":<t>,"pssPeriodEvaluations":<e>`,
/// for [`PacTrajectory::PssAutonomous`] it is the same shape
/// with `"trajectory":"pss-autonomous"` (`<t>` via
/// [`format_voltage`]); for [`PacTrajectory::Hb`] it is the
/// empty string, so HB PAC/PXF/PNoise JSON is byte-identical to
/// its pre-trajectory form (legacy keys and values unchanged).
/// No autonomous-specific keys exist beyond this existing
/// trajectory distinguishing (the solved period rides in the
/// block's existing `period` field).
fn pac_trajectory_json(
    trajectory: PacTrajectory,
    phase_time: f64,
    period_evaluations: usize,
) -> String {
    match trajectory {
        PacTrajectory::Hb => String::new(),
        PacTrajectory::Pss {
            steps_per_period: steps,
        } => format!(
            ",\"trajectory\":\"pss\",\"trajectorySteps\":{steps},\
             \"trajectoryPhaseTime\":{},\"pssPeriodEvaluations\":{period_evaluations}",
            format_voltage(phase_time)
        ),
        PacTrajectory::PssAutonomous {
            steps_per_period: steps,
        } => format!(
            ",\"trajectory\":\"pss-autonomous\",\"trajectorySteps\":{steps},\
             \"trajectoryPhaseTime\":{},\"pssPeriodEvaluations\":{period_evaluations}",
            format_voltage(phase_time)
        ),
    }
}

/// The PNoise referral keys of a summary JSON block, appended
/// after `integratedOutputVariance` (at the end of the block,
/// before its closing brace) ONLY when referral is on
/// (`input_source.is_some()`, presence-keyed like the identity
/// token):
/// `,"inputSource":"<p>","conversionSideband":<κ>,"integratedInputVariance":<v>`
/// (`<v>` via [`format_voltage`], or `null` when a hand-built
/// referral-on block carries no integrated variance — a real
/// run always carries `Some`). With referral off this is the
/// empty string, so HB PNoise JSON is byte-identical to its
/// pre-referral form (legacy keys and values unchanged).
fn pnoise_referral_json(pnoise: &PnoiseSummary) -> String {
    match &pnoise.input_source {
        Some(source) => {
            let integrated = match pnoise.integrated_input_variance {
                Some(value) => format_voltage(value),
                None => "null".to_string(),
            };
            format!(
                ",\"inputSource\":\"{}\",\"conversionSideband\":{},\
                 \"integratedInputVariance\":{integrated}",
                escape(source),
                pnoise.conversion_sideband
            )
        }
        None => String::new(),
    }
}

/// The PXF probe list as folded into the run identity (see
/// [`Analysis::identity_text`]): every entry encoded as
/// `<byte-length>:<name>`, entries joined by `,` and wrapped in
/// `[]` — e.g. `["VPROBE", "IPROBE"]` folds as
/// `[6:VPROBE,6:IPROBE]`, an empty list as `[]`, and a single empty
/// entry as `[0:]`.
///
/// The length prefix makes the encoding injective for ARBITRARY
/// names, independent of any element-name charset: a reader
/// recovers a name by reading the decimal length, then exactly that
/// many bytes, then the `,`/`]` delimiter — so names containing
/// `,`, `:`, digits, or brackets (which a plain comma join would
/// conflate, e.g. `["A,B", "C"]` vs `["A", "B,C"]`) can never make
/// two different probe lists fold alike. List order is preserved,
/// so reordered probes are different runs (their transfer columns
/// and persisted signal names are ordered differently).
fn pxf_identity_sources(input_sources: &[String]) -> String {
    let mut encoded = String::from("[");
    for (index, source) in input_sources.iter().enumerate() {
        if index > 0 {
            encoded.push(',');
        }
        encoded.push_str(&source.len().to_string());
        encoded.push(':');
        encoded.push_str(source);
    }
    encoded.push(']');
    encoded
}

/// `-0` and `0` are the same operating point, so they format alike.
fn canonical_number(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else {
        format!("{value}")
    }
}

/// One simulation request shared by every surface.
#[derive(Debug, Clone, PartialEq)]
pub struct SimulationRequest {
    /// Stored schematic name.
    pub schematic_name: String,
    /// Analysis to run.
    pub analysis: Analysis,
    /// Structural primitive-device package name.
    pub device_package: String,
    /// Compact device-model package name.
    pub model_package: String,
    /// Whether to store the exact result set under the project.
    pub persist: bool,
    /// Real linear solver for the Newton loop ([`SolverKind::SparseLu`] by
    /// default; AC and noise analysis stay on the dense complex LU even when
    /// this is [`SolverKind::Sparse`] or [`SolverKind::SparseLu`]).
    pub solver: SolverKind,
    /// Adaptive LTE step control for a transient analysis (true by default for
    /// [`Analysis::Tran`], false otherwise). Only valid with
    /// [`Analysis::Tran`]; enabling it for any other analysis is a malformed
    /// request. Tolerances are derived from the run's accuracy mode (see
    /// [`adaptive_options_for_accuracy`]).
    pub adaptive: bool,
    /// Simulation (device) temperature in kelvin, when a temperature corner
    /// is requested. `None` (the default) reproduces the historical
    /// behaviour and run ids exactly: BSIM4-subset cards evaluate at their
    /// own card temperature, and Verilog-A `$temperature`/`$vt`, the noise
    /// thermal terms, and the optional Level-1 `kt1`/`ute` and diode
    /// `xti` coefficients evaluate at the nominal 300.15 K.
    ///
    /// When set, the temperature is threaded only to evaluators that
    /// consume one (BSIM4-subset cards, Verilog-A, noise, the Level-1
    /// card's optional `kt1`/`ute` coefficients, and the diode's optional
    /// `xti` saturation-current exponent); the diode's explicit
    /// `thermal_voltage` field and linear elements are unaffected, and
    /// default (zero-coefficient) Level-1/diode cards are unchanged
    /// (see [`Circuit::set_temperature_k`]). A set
    /// temperature is folded into the run identity, so a corner run never
    /// collides with the nominal run; absent (`None`) adds nothing to the
    /// identity text.
    pub temperature_k: Option<f64>,
}

impl SimulationRequest {
    /// A request with the default packages, the `SparseLu` solver,
    /// LTE-adaptive transient for [`Analysis::Tran`], and no persistence.
    pub fn new(schematic_name: impl Into<String>, analysis: Analysis) -> Self {
        let adaptive = matches!(analysis, Analysis::Tran { .. });
        SimulationRequest {
            schematic_name: schematic_name.into(),
            analysis,
            device_package: DEFAULT_DEVICE_PACKAGE.to_string(),
            model_package: DEFAULT_MODEL_PACKAGE.to_string(),
            persist: false,
            solver: SolverKind::SparseLu,
            adaptive,
            temperature_k: None,
        }
    }

    /// An operating-point request.
    pub fn op(schematic_name: impl Into<String>) -> Self {
        Self::new(schematic_name, Analysis::Op)
    }

    /// A DC-sweep request.
    pub fn dc(
        schematic_name: impl Into<String>,
        source: impl Into<String>,
        start: f64,
        stop: f64,
        step: f64,
    ) -> Self {
        Self::new(
            schematic_name,
            Analysis::Dc {
                source: source.into(),
                start,
                stop,
                step,
            },
        )
    }

    /// An AC-sweep request.
    pub fn ac(
        schematic_name: impl Into<String>,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
    ) -> Self {
        Self::new(
            schematic_name,
            Analysis::Ac {
                start_frequency,
                stop_frequency,
                points,
            },
        )
    }

    /// A transient request.
    pub fn tran(schematic_name: impl Into<String>, time_step: f64, stop_time: f64) -> Self {
        Self::new(
            schematic_name,
            Analysis::Tran {
                time_step,
                stop_time,
            },
        )
    }

    /// A periodic-steady-state (driven shooting PSS) request.
    pub fn pss(schematic_name: impl Into<String>, period: f64, time_step: f64) -> Self {
        Self::new(schematic_name, Analysis::Pss { period, time_step })
    }

    /// An autonomous periodic-steady-state (free-running oscillator
    /// shooting PSS) request: `initial_period` is the first period guess
    /// in seconds and `steps_per_period` the fixed step count per period.
    pub fn pss_autonomous(
        schematic_name: impl Into<String>,
        initial_period: f64,
        steps_per_period: u32,
    ) -> Self {
        Self::new(
            schematic_name,
            Analysis::PssAutonomous {
                initial_period,
                steps_per_period,
            },
        )
    }

    /// A harmonic-balance request: periodic steady state truncated to
    /// `harmonics` harmonics of `period` (seconds).
    pub fn hb(schematic_name: impl Into<String>, period: f64, harmonics: usize) -> Self {
        Self::new(schematic_name, Analysis::Hb { period, harmonics })
    }

    /// A periodic-AC (PAC) request: the small-signal sideband
    /// response (`k = -harmonics..=harmonics`) about the trajectory
    /// at `period` (seconds) selected by `trajectory_steps`
    /// (`0` = HB trajectory, the historical default; `n > 0` =
    /// PSS shooting trajectory with `n` steps per period, subject
    /// to the core caps `4 * harmonics + 1 <= n <= 20_000`), driven
    /// by the named independent source `input_source` with a unit
    /// phasor, swept log-spaced over
    /// `start_frequency..=stop_frequency` at `points` input
    /// frequencies. An empty `input_source` selects the first
    /// independent source element of the bound circuit (the
    /// documented default, filled in by `resolve` before the run
    /// identity is hashed, so the default and the explicit name
    /// are the same run). Experiments remain HB-trajectory only
    /// (deferred PSS-trajectory experiments); see
    /// [`Analysis::Pac`] for the PSS shooting-cost caveat.
    ///
    /// Note: `trajectory_steps` is a trailing parameter added with
    /// trajectory selection — a breaking-within-workspace builder
    /// change (in-workspace callers pass `0` for the historical HB
    /// behaviour and run identity).
    ///
    /// Note: `autonomous` is a trailing parameter added with
    /// autonomous-trajectory selection — a further
    /// breaking-within-workspace builder change (in-workspace
    /// callers pass `false` for the historical behaviour and run
    /// identity). With `autonomous == true`, `period` is the
    /// initial-period guess and `trajectory_steps` is required
    /// `> 0` (core floor, refused by name at run time).
    #[allow(clippy::too_many_arguments)]
    pub fn pac(
        schematic_name: impl Into<String>,
        period: f64,
        harmonics: usize,
        input_source: impl Into<String>,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
        trajectory_steps: usize,
        autonomous: bool,
    ) -> Self {
        Self::new(
            schematic_name,
            Analysis::Pac {
                period,
                harmonics,
                input_source: input_source.into(),
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            },
        )
    }

    /// A periodic-transfer-function (PXF) request: the PAC sideband
    /// response (`k = -harmonics..=harmonics`) about the trajectory
    /// at `period` (seconds) selected by `trajectory_steps`
    /// (`0` = HB trajectory, the historical default; `n > 0` =
    /// PSS shooting trajectory with `n` steps per period, subject
    /// to the core caps `4 * harmonics + 1 <= n <= 20_000`, shared
    /// by every probe), solved in turn for each named independent
    /// source in `input_sources` (in list order: one transfer
    /// column per entry) with a unit phasor, swept log-spaced over
    /// `start_frequency..=stop_frequency` at `points` input
    /// frequencies per probe. Unlike [`Self::pac`], there is NO
    /// default probe: an empty `input_sources` list (or a blank,
    /// duplicate, unknown, or more-than-8 entry) is rejected by
    /// name at run time — the list-shape rules by the core PXF
    /// validation, an unknown non-blank name by bound-circuit
    /// resolution — never silently replaced. Cost is one trajectory
    /// (HB, or one PSS shooting run) plus `probes * points` dense
    /// LU solves (no multi-RHS reuse); experiments remain
    /// HB-trajectory only. See [`Analysis::Pxf`] for the PSS
    /// shooting-cost caveat.
    ///
    /// Note: `trajectory_steps` is a trailing parameter added with
    /// trajectory selection — a breaking-within-workspace builder
    /// change (in-workspace callers pass `0` for the historical HB
    /// behaviour and run identity).
    ///
    /// Note: `autonomous` is a trailing parameter added with
    /// autonomous-trajectory selection — a further
    /// breaking-within-workspace builder change (in-workspace
    /// callers pass `false` for the historical behaviour and run
    /// identity). With `autonomous == true`, `period` is the
    /// initial-period guess and `trajectory_steps` is required
    /// `> 0` (core floor, refused by name at run time).
    #[allow(clippy::too_many_arguments)]
    pub fn pxf(
        schematic_name: impl Into<String>,
        period: f64,
        harmonics: usize,
        input_sources: Vec<String>,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
        trajectory_steps: usize,
        autonomous: bool,
    ) -> Self {
        Self::new(
            schematic_name,
            Analysis::Pxf {
                period,
                harmonics,
                input_sources,
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                autonomous,
            },
        )
    }

    /// A periodic-noise (PNoise) request: the one-sided output
    /// noise density (V^2/Hz, full mode — see [`Analysis::Pnoise`]
    /// for the WG evidence) at `output_node` about the trajectory
    /// at `period` (seconds) selected by `trajectory_steps`
    /// (`0` = HB trajectory; `n > 0` = PSS shooting trajectory
    /// with `n` steps per period, subject to the core caps
    /// `4 * harmonics + 1 <= n <= 20_000`), swept log-spaced over
    /// `start_frequency..=stop_frequency` at `points` output
    /// frequencies. An empty `output_node` selects the first
    /// non-ground node of the bound circuit (the documented
    /// default, filled in by `resolve` before the run identity is
    /// hashed, mirroring the noise output-node default). The
    /// arm runs flicker at [`NoiseParameters::default()`]
    /// (folded into the run identity, see [`Analysis::Pnoise`]).
    /// Cost is one adjoint LU per output point (no noise-source
    /// multiplier) plus one shared trajectory; experiments are
    /// deferred (Phase-1 surfaces only) and gain NO referral
    /// arguments. See [`Analysis::Pnoise`].
    ///
    /// Input referral: trailing `input_source` /
    /// `conversion_sideband` (the D1 pair `(p, κ)`; see
    /// [`Analysis::Pnoise`]). `input_source = None` with
    /// `conversion_sideband = 0` is referral off — the
    /// historical behaviour and run identity. A non-blank
    /// `Some(p)` must name an independent source of the bound
    /// circuit (checked by `resolve`); a blank `Some(..)`
    /// passes through and is refused by name by the core.
    ///
    /// Note: `input_source` / `conversion_sideband` are trailing
    /// parameters added with referral — a breaking-within-workspace
    /// builder change (in-workspace callers pass `None` / `0` for
    /// the historical referral-off behaviour and run identity).
    ///
    /// Note: `autonomous` is a trailing parameter added with
    /// autonomous-trajectory selection — a further
    /// breaking-within-workspace builder change (in-workspace
    /// callers pass `false` for the historical behaviour and run
    /// identity). With `autonomous == true`, `period` is the
    /// initial-period guess and `trajectory_steps` is required
    /// `> 0` (core floor, refused by name at run time);
    /// autonomous composes with referral (derived-axis guard at
    /// the solved `f0`, in the core).
    #[allow(clippy::too_many_arguments)]
    pub fn pnoise(
        schematic_name: impl Into<String>,
        period: f64,
        harmonics: usize,
        output_node: impl Into<String>,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
        trajectory_steps: usize,
        input_source: Option<String>,
        conversion_sideband: i32,
        autonomous: bool,
    ) -> Self {
        Self::new(
            schematic_name,
            Analysis::Pnoise {
                period,
                harmonics,
                output_node: output_node.into(),
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                input_source,
                conversion_sideband,
                autonomous,
            },
        )
    }

    /// A noise-sweep request with the default output node and input source.
    pub fn noise(
        schematic_name: impl Into<String>,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
    ) -> Self {
        Self::new(
            schematic_name,
            Analysis::Noise {
                start_frequency,
                stop_frequency,
                points,
                output_node: None,
                input_source: None,
            },
        )
    }

    /// Selects the structural primitive-device package.
    pub fn with_device_package(mut self, name: impl Into<String>) -> Self {
        self.device_package = name.into();
        self
    }

    /// Selects the compact device-model package.
    pub fn with_model_package(mut self, name: impl Into<String>) -> Self {
        self.model_package = name.into();
        self
    }

    /// Persists the exact result set when `persist` is true.
    pub fn with_persist(mut self, persist: bool) -> Self {
        self.persist = persist;
        self
    }

    /// Selects the real linear solver of the Newton loop.
    pub fn with_solver(mut self, solver: SolverKind) -> Self {
        self.solver = solver;
        self
    }

    /// Enables adaptive LTE step control for a transient analysis when
    /// `adaptive` is true (the default is fixed-step). Enabling it for a
    /// non-transient analysis is rejected by the shared runner.
    pub fn with_adaptive(mut self, adaptive: bool) -> Self {
        self.adaptive = adaptive;
        self
    }

    /// Selects the simulation (device) temperature in kelvin for the run
    /// (the default is `None`: historical behaviour, nominal 300.15 K where
    /// a model has no card temperature of its own). A non-positive or
    /// non-finite temperature is rejected by the shared runner as a
    /// malformed request.
    pub fn with_temperature_k(mut self, temperature_k: Option<f64>) -> Self {
        self.temperature_k = temperature_k;
        self
    }
}

/// Adaptive LTE tolerances and step bounds derived from an accuracy mode.
///
/// The LTE tolerances are derived from the mode's Newton tolerances:
///
/// - `reltol` and `vntol` are loosened by 1000 and capped at the library
///   defaults (1e-3 and 1e-6), so liberal and moderate land on the caps and
///   conservative gets 1e-6 / 1e-9;
/// - `abstol` is loosened by 100000 and clamped to `[1e-4, 1e-3]` A, giving
///   liberal 1e-3 A and moderate/conservative 1e-4 A.
///
/// The loosening is not cosmetic: the LTE estimate is a second divided
/// difference of accepted solutions, so at the modes' own tolerances it is
/// dominated by Newton iteration noise and rejects steps no matter how
/// small they get -- and for branch currents the noise *grows* as the step
/// shrinks, because Newton resolves them only to their KCL row term scale,
/// which the capacitor companion conductances (`C/h`) inflate. The
/// `abstol` floor therefore sits well above the library default (1e-9 A):
/// branch-current LTE is a guard against gross discontinuities, while the
/// voltage tolerances above do the actual step control. The remaining
/// bounds are expressed relative to the requested run:
///
/// - the initial step is the requested transient `time_step` (clamped by the
///   adaptive controller to `[min_step, max_step]` below);
/// - `max_step` is the smaller of `time_step` and a fiftieth of `stop_time`
///   (SPICE's default `tmax`), so error control only ever refines;
/// - `min_step` is one millionth of the smaller of `time_step` and
///   `stop_time`, which bounds how far below the requested resolution the
///   controller can refine before it reports exhaustion instead of looping;
/// - `max_steps` keeps the library default cap on attempted steps.
///
/// Invalid `time_step`/`stop_time` values are not repaired here:
/// [`Circuit::transient_adaptive`](crate::Circuit::transient_adaptive)
/// validates them and reports the error.
pub fn adaptive_options_for_accuracy(
    accuracy: AccuracyMode,
    time_step: f64,
    stop_time: f64,
) -> AdaptiveOptions {
    let settings = accuracy.settings();
    let defaults = AdaptiveOptions::default();
    AdaptiveOptions {
        reltol: (settings.reltol * 1e3).min(defaults.reltol),
        vntol: (settings.vntol * 1e3).min(defaults.vntol),
        // Loosened by 1e5 and clamped to [1e-4, 1e-3] A: see the doc above.
        abstol: (settings.abstol * 1e5).clamp(1e-4, 1e-3),
        min_step: time_step.min(stop_time) * 1e-6,
        // SPICE's default `tmax`. Longer steps over a quiet stretch damp an
        // instability (an oscillator leaving its balance point) out of
        // existence, since the integrator is stable where the circuit is not.
        max_step: time_step.min(stop_time / 50.0),
        max_steps: defaults.max_steps,
    }
}

/// Whether a [`SimulationError`] is a malformed request or an execution failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SimulationErrorKind {
    /// Unknown package or otherwise invalid request (MCP `-32602`).
    Request,
    /// Store, netlist, model, project, or solver failure (MCP `-32001`).
    Runtime,
}

/// Simulation workflow error with a human-readable message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulationError {
    kind: SimulationErrorKind,
    message: String,
}

impl SimulationError {
    /// A malformed-request error.
    pub fn request(message: impl Into<String>) -> Self {
        SimulationError {
            kind: SimulationErrorKind::Request,
            message: message.into(),
        }
    }

    /// An execution error.
    pub fn runtime(message: impl Into<String>) -> Self {
        SimulationError {
            kind: SimulationErrorKind::Runtime,
            message: message.into(),
        }
    }

    /// Which class of failure this is.
    pub fn kind(&self) -> SimulationErrorKind {
        self.kind
    }

    /// The human-readable message, unchanged across surfaces.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for SimulationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SimulationError {}

impl From<SimError> for SimulationError {
    fn from(error: SimError) -> Self {
        SimulationError::runtime(error.0)
    }
}

impl From<SchematicError> for SimulationError {
    fn from(error: SchematicError) -> Self {
        SimulationError::runtime(error.0)
    }
}

impl From<icstudio_netlist::NetlistError> for SimulationError {
    fn from(error: icstudio_netlist::NetlistError) -> Self {
        SimulationError::runtime(error.0)
    }
}

impl From<icstudio_results::ResultError> for SimulationError {
    fn from(error: icstudio_results::ResultError) -> Self {
        SimulationError::runtime(error.0)
    }
}

/// Bounded DC-sweep summary.
///
/// The legacy `minimum`/`maximum`/`final_value` fields describe the **swept
/// source's positive node** (the stimulus), not a circuit output; the JSON
/// keeps them under `output` for compatibility and also names the swept node.
/// Every other non-ground node is summarized under `outputs`, so a transfer
/// curve can be read from a DC sweep (issue #14).
#[derive(Debug, Clone, PartialEq)]
pub struct DcSummary {
    /// Number of sweep points.
    pub points: usize,
    /// Swept independent source.
    pub source: String,
    /// Positive node of the swept source.
    pub swept_node: String,
    /// Minimum stimulus voltage.
    pub minimum: f64,
    /// Maximum stimulus voltage.
    pub maximum: f64,
    /// Stimulus voltage at the last point.
    pub final_value: f64,
    /// Summaries of every non-ground node except the swept node, in circuit
    /// node order. Empty when the circuit has more than
    /// [`MAX_SUMMARY_SIGNALS`] such nodes: a partial list would make a
    /// caller reject an output node that exists, so absence means "re-sweep
    /// for the node you need" instead.
    pub outputs: Vec<SignalSummary>,
}

/// One signal's bounded statistics inside a [`SweepSummary`].
#[derive(Debug, Clone, PartialEq)]
pub struct SignalSummary {
    /// Signal name (node, `<node>|mag|`, or a noise density name).
    pub name: String,
    /// Physical unit of the values.
    pub unit: String,
    /// Total number of samples on the axis.
    pub samples: usize,
    /// Smallest value.
    pub minimum: f64,
    /// Largest value.
    pub maximum: f64,
    /// Value at the first sample.
    pub first: f64,
    /// Value at the last sample.
    pub last: f64,
    /// At most [`MAX_SUMMARY_POINTS`] strided `(axis, value)` samples, with
    /// both endpoints always included.
    pub preview: Vec<(f64, f64)>,
}

/// Bounded sweep summary shared by transient, AC, and noise analyses.
///
/// Every vector-valued analysis is reduced to this shape: the axis extent,
/// the full sample count, per-signal statistics, and a bounded preview.
#[derive(Debug, Clone, PartialEq)]
pub struct SweepSummary {
    /// Total number of samples on the sweep axis.
    pub points: usize,
    /// Number of samples kept in each signal preview (at most
    /// [`MAX_SUMMARY_POINTS`]).
    pub sampled: usize,
    /// First axis value (seconds or hertz).
    pub start: f64,
    /// Last axis value (seconds or hertz).
    pub stop: f64,
    /// Whether any signal or preview point was dropped from the summary.
    pub truncated: bool,
    /// Per-signal bounded statistics, at most [`MAX_SUMMARY_SIGNALS`] entries.
    pub signals: Vec<SignalSummary>,
}

/// Noise-specific members of a noise [`SweepSummary`].
#[derive(Debug, Clone, PartialEq)]
pub struct NoiseSummary {
    /// Output node the noise is measured at.
    pub output_node: String,
    /// Input source the noise is referred to.
    pub input_source: String,
    /// Integrated output noise over the sweep band (V^2).
    pub integrated_output_variance: f64,
    /// Integrated input-referred noise over the sweep band.
    pub integrated_input_variance: f64,
}

/// Bounded adaptive-transient counters of an adaptive [`Analysis::Tran`] run.
///
/// Only counts and the accepted step extent are carried: no per-step data
/// leaves the engine through a summary.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdaptiveSummary {
    /// Attempted steps accepted by the LTE controller.
    pub accepted: usize,
    /// Attempted steps rejected (LTE violation or Newton failure) and retried
    /// at a smaller step.
    pub rejected: usize,
    /// Smallest accepted step in seconds (the final landing step may be
    /// shorter than the configured minimum).
    pub min_step: f64,
    /// Largest accepted step in seconds.
    pub max_step: f64,
}

/// Bounded, deterministic simulation summary shared by every caller.
/// Bounded PSS counters of a periodic-steady-state run.
///
/// Only the period and the shooting counters are carried: no per-evaluation
/// data leaves the engine through a summary (the waveform itself is in the
/// sweep summary and, when persisted, in the result set).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PssSummary {
    /// Period in seconds: the stimulus period for driven PSS, the solved
    /// period for autonomous PSS (`pss-auto`).
    pub period: f64,
    /// Accepted shooting Newton updates (warmup Picard sweeps excluded).
    pub shooting_iterations: usize,
    /// Period-map evaluations spent.
    pub period_evaluations: usize,
    /// Final weighted residual ratio (at most one on convergence).
    pub residual_ratio: f64,
}

/// Bounded HB counters of a harmonic-balance run.
///
/// Only the period, harmonic count, and convergence counters are
/// carried: no per-evaluation data leaves the engine through a summary
/// (the waveform itself is in the sweep summary and, when persisted, in
/// the result set). HB measure experiments are deferred, so no measure
/// results appear here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HbSummary {
    /// Stimulus period in seconds.
    pub period: f64,
    /// Number of retained harmonics `H`.
    pub harmonics: usize,
    /// Time samples per period, `M = 3 * (2H + 1)` (derived from
    /// `harmonics` by the core solver, reported here for convenience).
    pub samples_per_period: usize,
    /// Accepted block Newton updates, summed over the continuation
    /// stages.
    pub newton_iterations: usize,
    /// Final weighted max residual ratio (at most one on convergence).
    pub residual_ratio: f64,
    /// Highest-retained-harmonic tail-guard ratio.
    pub tail_ratio: f64,
}

/// Bounded PAC counters of a periodic-AC run.
///
/// Only the LO period, harmonic count, the resolved input source,
/// the trajectory selection, and the convergence counters are
/// carried: no per-sideband data leaves the engine through a
/// summary (the `k = 0` magnitudes are in the sweep summary preview
/// and, when persisted, every sideband is in the result set). The
/// `residual_ratio`/`tail_ratio` pair is the PAC block acceptance;
/// the `hb_*` fields describe the trajectory that was linearized
/// about — on the HB path they are the HB counters, and on the PSS
/// path `hb_newton_iterations` carries the PSS shooting iterations,
/// `hb_residual_ratio` the PSS shooting residual ratio, and
/// `hb_tail_ratio` is `0.0` (the solution reinterpretation carried
/// over unchanged). Both tail ratios are reported, not gated (the
/// spike S4 decision). The `trajectory` /
/// `trajectory_phase_time` / `pss_period_evaluations` fields mirror
/// the solution's: `Hb` / `0.0` / `0` on the HB path, and
/// `Pss { steps_per_period }` with the PSS phase time and shoot
/// period-evaluation count otherwise. In summary JSON the
/// trajectory keys are emitted ONLY on the PSS paths (omitted when
/// HB), so HB PAC JSON stays byte-identical to its pre-trajectory
/// form; the struct fields are always present with the HB defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct PacSummary {
    /// Trajectory period in seconds: the given period on the
    /// HB/driven-PSS paths, the SOLVED period on the autonomous
    /// path (from `solution.period`, never the guess).
    pub period: f64,
    /// Number of retained sidebands each way, `H`.
    pub harmonics: usize,
    /// Time samples per period of the trajectory: `M = 3 * (2H + 1)`
    /// on the HB path (derived from `harmonics` by the core solver,
    /// reported here for convenience), `steps_per_period` on the
    /// PSS path.
    pub samples_per_period: usize,
    /// Resolved input source driven with a unit phasor.
    pub input_source: String,
    /// Final weighted PAC block residual ratio, maximum over the
    /// input frequencies (at most one on acceptance).
    pub residual_ratio: f64,
    /// PAC sideband tail ratio, maximum over the input frequencies
    /// (reported, not gated).
    pub tail_ratio: f64,
    /// Accepted block Newton updates of the underlying HB
    /// trajectory, summed over its continuation stages (PSS path:
    /// the PSS shooting iterations, per the solution
    /// reinterpretation).
    pub hb_newton_iterations: usize,
    /// Final weighted HB residual ratio (at most one on
    /// convergence) (PSS path: the PSS shooting residual ratio).
    pub hb_residual_ratio: f64,
    /// HB highest-retained-harmonic tail ratio (reported)
    /// (PSS path: `0.0`).
    pub hb_tail_ratio: f64,
    /// Trajectory linearized about: [`PacTrajectory::Hb`],
    /// [`PacTrajectory::Pss`], or [`PacTrajectory::PssAutonomous`]
    /// with its `steps_per_period`.
    pub trajectory: PacTrajectory,
    /// Trajectory phase origin in seconds: `0.0` for HB, the PSS
    /// `t_phase` otherwise.
    pub trajectory_phase_time: f64,
    /// PSS shooting period evaluations spent (`0` for HB).
    pub pss_period_evaluations: usize,
}

/// Bounded PXF counters of a periodic-transfer-function run.
///
/// Only the LO period, harmonic count, the resolved probe list,
/// the input-point count, the trajectory selection, and the
/// convergence counters are carried: no per-sideband data leaves
/// the engine through a summary (the first probe's `k = 0`
/// magnitudes are in the sweep summary preview and, when
/// persisted, every probe/sideband is in the result set).
/// Experiments remain HB-trajectory only (deferred PSS-trajectory
/// experiments), so no measure results appear here. The
/// `residual_ratio`/`tail_ratio` pair is the PXF block acceptance
/// (the maxima over all `(probe, frequency)` solves; ONE trajectory
/// — HB, or one PSS shooting run shared by every probe column —
/// is shared, but each probe/frequency pair re-solves its block
/// system by dense LU — the cost model is one trajectory plus
/// `probes * points` LU solves, with no multi-RHS or factorization
/// reuse); the `hb_*` fields describe that shared trajectory
/// (PSS path reinterpretation as in [`PacSummary`]). Both tail
/// ratios are reported, not gated (the spike S4 decision). The
/// `trajectory` / `trajectory_phase_time` /
/// `pss_period_evaluations` fields mirror the solution's (see
/// [`PacSummary`]); in summary JSON the trajectory keys are
/// emitted ONLY on the PSS paths (omitted when HB), so HB PXF JSON
/// stays byte-identical to its pre-trajectory form; the struct
/// fields are always present with the HB defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct PxfSummary {
    /// Trajectory period in seconds: the given period on the
    /// HB/driven-PSS paths, the SOLVED period on the autonomous
    /// path (from `solution.period`, never the guess).
    pub period: f64,
    /// Number of retained sidebands each way, `H`.
    pub harmonics: usize,
    /// Time samples per period of the trajectory: `M = 3 * (2H + 1)`
    /// on the HB path (derived from `harmonics` by the core solver,
    /// reported here for convenience), `steps_per_period` on the
    /// PSS path.
    pub samples_per_period: usize,
    /// Resolved probe sources, in transfer-column order (the bound
    /// element names as stored in the solution; each is one
    /// persisted signal-name probe segment).
    pub input_sources: Vec<String>,
    /// Number of input-frequency points (per probe).
    pub points: usize,
    /// Final weighted PXF block residual ratio, maximum over all
    /// `(probe, frequency)` solves (at most one on acceptance).
    pub residual_ratio: f64,
    /// PXF sideband tail ratio, maximum over all
    /// `(probe, frequency)` solves (reported, not gated).
    pub tail_ratio: f64,
    /// Accepted block Newton updates of the shared underlying HB
    /// trajectory, summed over its continuation stages (PSS path:
    /// the PSS shooting iterations, per the solution
    /// reinterpretation).
    pub hb_newton_iterations: usize,
    /// Final weighted HB residual ratio (at most one on
    /// convergence) (PSS path: the PSS shooting residual ratio).
    pub hb_residual_ratio: f64,
    /// HB highest-retained-harmonic tail ratio (reported)
    /// (PSS path: `0.0`).
    pub hb_tail_ratio: f64,
    /// Trajectory linearized about: [`PacTrajectory::Hb`],
    /// [`PacTrajectory::Pss`], or [`PacTrajectory::PssAutonomous`]
    /// with its `steps_per_period`.
    pub trajectory: PacTrajectory,
    /// Trajectory phase origin in seconds: `0.0` for HB, the PSS
    /// `t_phase` otherwise.
    pub trajectory_phase_time: f64,
    /// PSS shooting period evaluations spent (`0` for HB).
    pub pss_period_evaluations: usize,
}

/// Bounded PNoise counters of a periodic-noise run.
///
/// Only the LO period, harmonic count, the resolved output node,
/// the output-point count, the trajectory selection, the
/// convergence counters, the included/excluded noise-source
/// metadata, the maximum cross-term fraction, and the integrated
/// output variance are carried: no per-frequency density leaves
/// the engine through this block (the full-mode densities are in
/// the sweep summary preview and, when persisted, in the result
/// set). Full mode is enabled by WG evidence (see
/// [`Analysis::Pnoise`]): the diagonal density and per-frequency
/// fraction stay in the core solution, and this block carries
/// `cross_term_max_fraction`, the maximum fraction over the
/// output frequencies. Flicker excluded phase 1, and capacitor,
/// inductor, and Verilog-A noise are excluded by name; the
/// included/excluded counts and class lists are the core
/// solution's metadata verbatim. The `residual_ratio`/`tail_ratio`
/// pair is the adjoint
/// block acceptance (reported tail, as in PAC); the `hb_*` fields
/// and the `trajectory` / `trajectory_phase_time` /
/// `pss_period_evaluations` fields mirror the solution's (see
/// [`PacSummary`], including the PSS-path reinterpretation); in
/// summary JSON the trajectory keys are emitted ONLY on the PSS
/// path (omitted when HB), and the struct fields are always
/// present with the HB defaults. The referral fields mirror the
/// solution's D1 pair (see [`Analysis::Pnoise`]): `input_source`
/// / `conversion_sideband` echo the named probe/sideband
/// (`None` / `0` with referral off) and
/// `integrated_input_variance` is the log-trapezoidal integral
/// of the referred density over the derived input axis
/// ([`PnoiseSolution::integrate_input_referred`], `None` when
/// referral is off); in summary JSON all three keys are emitted
/// ONLY when `input_source.is_some()` (presence-keyed, after
/// `integratedOutputVariance` at the end of the `pnoise`
/// block), so referral-off JSON is byte-identical to the
/// pre-referral form.
#[derive(Debug, Clone, PartialEq)]
pub struct PnoiseSummary {
    /// Trajectory period in seconds: the given period on the
    /// HB/driven-PSS paths, the SOLVED period on the autonomous
    /// path (from `solution.period`, never the guess).
    pub period: f64,
    /// Number of retained sidebands each way, `H`.
    pub harmonics: usize,
    /// Time samples per period of the trajectory: `M = 3 * (2H + 1)`
    /// on the HB path (derived from `harmonics` by the core solver,
    /// reported here for convenience), `steps_per_period` on the
    /// PSS path.
    pub samples_per_period: usize,
    /// Resolved output node whose noise density was computed.
    pub output_node: String,
    /// Number of output-frequency points.
    pub points: usize,
    /// Final weighted PNoise adjoint block residual ratio,
    /// maximum over the output frequencies (at most one on
    /// acceptance).
    pub residual_ratio: f64,
    /// Adjoint sideband tail ratio, maximum over the output
    /// frequencies (reported, not gated).
    pub tail_ratio: f64,
    /// Trajectory linearized about: [`PacTrajectory::Hb`],
    /// [`PacTrajectory::Pss`], or [`PacTrajectory::PssAutonomous`]
    /// with its `steps_per_period`.
    pub trajectory: PacTrajectory,
    /// Trajectory phase origin in seconds: `0.0` for HB, the PSS
    /// `t_phase` otherwise.
    pub trajectory_phase_time: f64,
    /// PSS shooting period evaluations spent (`0` for HB).
    pub pss_period_evaluations: usize,
    /// Accepted block Newton updates of the underlying HB
    /// trajectory, summed over its continuation stages (PSS path:
    /// the PSS shooting iterations, per the solution
    /// reinterpretation).
    pub hb_newton_iterations: usize,
    /// Final weighted HB residual ratio (at most one on
    /// convergence) (PSS path: the PSS shooting residual ratio).
    pub hb_residual_ratio: f64,
    /// HB highest-retained-harmonic tail ratio (reported)
    /// (PSS path: `0.0`).
    pub hb_tail_ratio: f64,
    /// Number of included (thermal-noise) sources: resistors,
    /// MOSFETs (Level-1 and BSIM4-subset thermal), and Shockley
    /// diodes (shot+thermal).
    pub included_source_count: usize,
    /// Number of excluded-by-name sources: capacitors,
    /// inductors, and Verilog-A instances.
    pub excluded_source_count: usize,
    /// Included source-class names actually present, in
    /// first-appearance order (e.g. `resistor thermal`).
    pub included_source_classes: Vec<String>,
    /// Excluded source-class names actually present, in
    /// first-appearance order (e.g. `capacitor`, `inductor`).
    pub excluded_source_classes: Vec<String>,
    /// Maximum over the output frequencies of the cross-term
    /// fraction `(full - diagonal) / full` (`0` where `full`
    /// is `0`); the full density summary/persisted signals carry
    /// is the WG-evidence-enabled mode.
    pub cross_term_max_fraction: f64,
    /// Log-trapezoidal integral of the full output density over
    /// the output frequencies (V^2), from
    /// [`PnoiseSolution::integrate`].
    pub integrated_output_variance: f64,
    /// Input-referral probe `p` echoed from the solution
    /// (`None` when referral is off, the legacy behaviour).
    pub input_source: Option<String>,
    /// Conversion sideband `κ` echoed from the solution (`0`
    /// when referral is off).
    pub conversion_sideband: i32,
    /// Log-trapezoidal integral of the pair-referred density
    /// over the derived input axis (V^2 for a voltage probe,
    /// A^2 for a current probe), from the solution's
    /// `integrated_input_variance` / [`PnoiseSolution::integrate_input_referred`];
    /// `None` when referral is off.
    pub integrated_input_variance: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SimulationSummary {
    analysis: String,
    run_id: String,
    persisted_run: Option<String>,
    accuracy: AccuracyMode,
    solver: SolverKind,
    adaptive: Option<AdaptiveSummary>,
    pss: Option<PssSummary>,
    hb: Option<HbSummary>,
    pac: Option<PacSummary>,
    pxf: Option<PxfSummary>,
    pnoise: Option<PnoiseSummary>,
    iterations: usize,
    converged: bool,
    warning: Option<String>,
    node_voltages: Vec<(String, f64)>,
    /// MOSFET bias values of an operating point; empty otherwise.
    devices: Vec<MosBias>,
    dc: Option<DcSummary>,
    sweep: Option<SweepSummary>,
    noise: Option<NoiseSummary>,
}

impl SimulationSummary {
    /// Analysis name (`op`, `dc`, `tran`, `pss`, `pss-auto`, `hb`, `ac`,
    /// `pac`, `pxf`, `pnoise`, or `noise`).
    pub fn analysis(&self) -> &str {
        &self.analysis
    }

    /// Deterministic run id, `<schematic>-<analysis>-<input hash>`.
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// Run id of the persisted result set, when persistence was requested.
    pub fn persisted_run(&self) -> Option<&str> {
        self.persisted_run.as_deref()
    }

    /// Accuracy mode the analysis ran under.
    pub fn accuracy(&self) -> AccuracyMode {
        self.accuracy
    }

    /// Real linear solver the Newton loop ran under (`"dense"`,
    /// `"sparse"`, or `"sparse-lu"`).
    pub fn solver(&self) -> SolverKind {
        self.solver
    }

    /// Adaptive LTE counters, for an adaptive transient run only.
    pub fn adaptive(&self) -> Option<&AdaptiveSummary> {
        self.adaptive.as_ref()
    }

    /// PSS shooting counters, for a periodic-steady-state run only.
    pub fn pss(&self) -> Option<&PssSummary> {
        self.pss.as_ref()
    }

    /// HB counters, for a harmonic-balance run only.
    pub fn hb(&self) -> Option<&HbSummary> {
        self.hb.as_ref()
    }

    /// PAC counters, for a periodic-AC run only.
    pub fn pac(&self) -> Option<&PacSummary> {
        self.pac.as_ref()
    }

    /// PXF counters, for a periodic-transfer-function run only.
    pub fn pxf(&self) -> Option<&PxfSummary> {
        self.pxf.as_ref()
    }

    /// PNoise counters, for a periodic-noise run only.
    pub fn pnoise(&self) -> Option<&PnoiseSummary> {
        self.pnoise.as_ref()
    }

    /// Newton iterations spent by the analysis (the operating-point solve for
    /// AC, every sweep point for DC).
    pub fn iterations(&self) -> usize {
        self.iterations
    }

    /// Whether the analysis converged. A non-converged operating point still
    /// returns a summary, with this flag false and [`Self::warning`] set.
    pub fn converged(&self) -> bool {
        self.converged
    }

    /// Solver warning, when the analysis did not converge.
    pub fn warning(&self) -> Option<&str> {
        self.warning.as_deref()
    }

    /// Operating-point node voltages in circuit node order, capped at
    /// [`MAX_SUMMARY_NODES`] entries. Empty for every sweep analysis.
    pub fn node_voltages(&self) -> &[(String, f64)] {
        &self.node_voltages
    }

    /// DC-sweep summary, when the analysis was a DC sweep.
    pub fn dc(&self) -> Option<&DcSummary> {
        self.dc.as_ref()
    }

    /// Sweep summary, when the analysis was transient, AC, or noise.
    pub fn sweep(&self) -> Option<&SweepSummary> {
        self.sweep.as_ref()
    }

    /// Noise-specific summary members, for a noise analysis.
    pub fn noise(&self) -> Option<&NoiseSummary> {
        self.noise.as_ref()
    }

    /// The accuracy block plus iteration and convergence fields.
    fn accuracy_json(&self) -> String {
        let settings = self.accuracy.settings();
        let warning = match &self.warning {
            Some(warning) => format!(",\"warning\":\"{}\"", escape(warning)),
            None => String::new(),
        };
        format!(
            "\"accuracy\":{{\"mode\":\"{}\",\"reltol\":{},\"abstol\":{},\"vntol\":{},\
\"maxIterations\":{}}},\"iterations\":{},\"converged\":{},\"solver\":\"{}\"{warning}",
            self.accuracy.name(),
            format_voltage(settings.reltol),
            format_voltage(settings.abstol),
            format_voltage(settings.vntol),
            settings.max_iterations,
            self.iterations,
            self.converged,
            self.solver.name()
        )
    }

    /// The one-line summary JSON every surface prints or returns.
    pub fn to_json(&self) -> String {
        let persisted = match &self.persisted_run {
            Some(run) => format!(",\"persistedRun\":\"{}\"", escape(run)),
            None => String::new(),
        };
        let accuracy = self.accuracy_json();
        match (&self.dc, &self.sweep) {
            (Some(dc), _) => {
                let outputs = dc
                    .outputs
                    .iter()
                    .map(signal_json)
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    "{{\"analysis\":\"dc\",\"runId\":\"{}\",{accuracy},\"points\":{},\"source\":\"{}\",\
\"sweptNode\":\"{}\",\"output\":{{\"min\":{},\"max\":{},\"final\":{}}},\"outputs\":[{}]{persisted}}}",
                    escape(&self.run_id),
                    dc.points,
                    escape(&dc.source),
                    escape(&dc.swept_node),
                    format_voltage(dc.minimum),
                    format_voltage(dc.maximum),
                    format_voltage(dc.final_value),
                    outputs
                )
            }
            (None, Some(sweep)) => {
                let noise = match &self.noise {
                    Some(noise) => format!(
                        ",\"outputNode\":\"{}\",\"inputSource\":\"{}\",\
\"integratedOutputVariance\":{},\"integratedInputVariance\":{}",
                        escape(&noise.output_node),
                        escape(&noise.input_source),
                        format_voltage(noise.integrated_output_variance),
                        format_voltage(noise.integrated_input_variance)
                    ),
                    None => String::new(),
                };
                let adaptive = match &self.adaptive {
                    Some(adaptive) => format!(
                        ",\"adaptive\":{{\"accepted\":{},\"rejected\":{},\"minStep\":{},\"maxStep\":{}}}",
                        adaptive.accepted,
                        adaptive.rejected,
                        format_voltage(adaptive.min_step),
                        format_voltage(adaptive.max_step)
                    ),
                    None => String::new(),
                };
                // Emitted only for PSS runs, so every legacy summary JSON
                // stays byte-identical.
                let pss = match &self.pss {
                    Some(pss) => format!(
                        ",\"pss\":{{\"period\":{},\"shootingIterations\":{},\"periodEvaluations\":{},\"residualRatio\":{}}}",
                        format_voltage(pss.period),
                        pss.shooting_iterations,
                        pss.period_evaluations,
                        format_voltage(pss.residual_ratio)
                    ),
                    None => String::new(),
                };
                // Emitted only for HB runs, so every legacy summary JSON
                // stays byte-identical.
                let hb = match &self.hb {
                    Some(hb) => format!(
                        ",\"hb\":{{\"period\":{},\"harmonics\":{},\"samplesPerPeriod\":{},\"newtonIterations\":{},\"residualRatio\":{},\"tailRatio\":{}}}",
                        format_voltage(hb.period),
                        hb.harmonics,
                        hb.samples_per_period,
                        hb.newton_iterations,
                        format_voltage(hb.residual_ratio),
                        format_voltage(hb.tail_ratio)
                    ),
                    None => String::new(),
                };
                // Emitted only for PAC runs, so every legacy summary JSON
                // stays byte-identical. The trajectory keys are emitted
                // only on the PSS path (see `pac_trajectory_json`), so
                // HB PAC JSON is byte-identical to its pre-trajectory form.
                let pac = match &self.pac {
                    Some(pac) => format!(
                        ",\"pac\":{{\"period\":{},\"harmonics\":{},\"samplesPerPeriod\":{},\
\"inputSource\":\"{}\",\"residualRatio\":{},\"tailRatio\":{},\"hbNewtonIterations\":{},\
\"hbResidualRatio\":{},\"hbTailRatio\":{}{}}}",
                        format_voltage(pac.period),
                        pac.harmonics,
                        pac.samples_per_period,
                        escape(&pac.input_source),
                        format_voltage(pac.residual_ratio),
                        format_voltage(pac.tail_ratio),
                        pac.hb_newton_iterations,
                        format_voltage(pac.hb_residual_ratio),
                        format_voltage(pac.hb_tail_ratio),
                        pac_trajectory_json(
                            pac.trajectory,
                            pac.trajectory_phase_time,
                            pac.pss_period_evaluations
                        )
                    ),
                    None => String::new(),
                };
                // Emitted only for PXF runs, so every legacy summary JSON
                // stays byte-identical. The trajectory keys are emitted
                // only on the PSS path (see `pac_trajectory_json`), so
                // HB PXF JSON is byte-identical to its pre-trajectory form.
                let pxf = match &self.pxf {
                    Some(pxf) => format!(
                        ",\"pxf\":{{\"period\":{},\"harmonics\":{},\"samplesPerPeriod\":{},\
\"inputSources\":[{}],\"points\":{},\"residualRatio\":{},\"tailRatio\":{},\
\"hbNewtonIterations\":{},\"hbResidualRatio\":{},\"hbTailRatio\":{}{}}}",
                        format_voltage(pxf.period),
                        pxf.harmonics,
                        pxf.samples_per_period,
                        pxf.input_sources
                            .iter()
                            .map(|source| format!("\"{}\"", escape(source)))
                            .collect::<Vec<_>>()
                            .join(","),
                        pxf.points,
                        format_voltage(pxf.residual_ratio),
                        format_voltage(pxf.tail_ratio),
                        pxf.hb_newton_iterations,
                        format_voltage(pxf.hb_residual_ratio),
                        format_voltage(pxf.hb_tail_ratio),
                        pac_trajectory_json(
                            pxf.trajectory,
                            pxf.trajectory_phase_time,
                            pxf.pss_period_evaluations
                        )
                    ),
                    None => String::new(),
                };
                // Emitted only for PNoise runs, so every legacy summary JSON
                // stays byte-identical. The trajectory keys are emitted
                // only on the PSS path (see `pac_trajectory_json`), so
                // HB PNoise JSON carries no trajectory keys. The block
                // sits after `pxf` and before the flat noise fields.
                // The referral keys are emitted only when referral is on
                // (see `pnoise_referral_json`), after
                // `integratedOutputVariance` at the end of the block, so
                // referral-off PNoise JSON is byte-identical to its
                // pre-referral form.
                let pnoise = match &self.pnoise {
                    Some(pnoise) => format!(
                        ",\"pnoise\":{{\"period\":{},\"harmonics\":{},\"samplesPerPeriod\":{},\
\"outputNode\":\"{}\",\"points\":{},\"residualRatio\":{},\"tailRatio\":{},\
\"hbNewtonIterations\":{},\"hbResidualRatio\":{},\"hbTailRatio\":{}{},\
\"includedSourceCount\":{},\"excludedSourceCount\":{},\
\"includedSourceClasses\":[{}],\"excludedSourceClasses\":[{}],\
\"crossTermMaxFraction\":{},\"integratedOutputVariance\":{}{}}}",
                        format_voltage(pnoise.period),
                        pnoise.harmonics,
                        pnoise.samples_per_period,
                        escape(&pnoise.output_node),
                        pnoise.points,
                        format_voltage(pnoise.residual_ratio),
                        format_voltage(pnoise.tail_ratio),
                        pnoise.hb_newton_iterations,
                        format_voltage(pnoise.hb_residual_ratio),
                        format_voltage(pnoise.hb_tail_ratio),
                        pac_trajectory_json(
                            pnoise.trajectory,
                            pnoise.trajectory_phase_time,
                            pnoise.pss_period_evaluations
                        ),
                        pnoise.included_source_count,
                        pnoise.excluded_source_count,
                        pnoise
                            .included_source_classes
                            .iter()
                            .map(|source| format!("\"{}\"", escape(source)))
                            .collect::<Vec<_>>()
                            .join(","),
                        pnoise
                            .excluded_source_classes
                            .iter()
                            .map(|source| format!("\"{}\"", escape(source)))
                            .collect::<Vec<_>>()
                            .join(","),
                        format_voltage(pnoise.cross_term_max_fraction),
                        format_voltage(pnoise.integrated_output_variance),
                        pnoise_referral_json(pnoise)
                    ),
                    None => String::new(),
                };
                let signals = sweep.signals.iter().map(signal_json).collect::<Vec<_>>();
                format!(
                    "{{\"analysis\":\"{}\",\"runId\":\"{}\",{accuracy},\"points\":{},\
\"sampled\":{},\"start\":{},\"stop\":{},\"truncated\":{}{adaptive}{pss}{hb}{pac}{pxf}{pnoise}{noise},\"signals\":[{}]{persisted}}}",
                    escape(&self.analysis),
                    escape(&self.run_id),
                    sweep.points,
                    sweep.sampled,
                    format_voltage(sweep.start),
                    format_voltage(sweep.stop),
                    sweep.truncated,
                    signals.join(",")
                )
            }
            (None, None) => {
                let entries = self
                    .node_voltages
                    .iter()
                    .map(|(node, voltage)| {
                        format!(
                            "{{\"node\":\"{}\",\"voltage\":{}}}",
                            escape(node),
                            format_voltage(*voltage)
                        )
                    })
                    .collect::<Vec<_>>();
                // Emitted only with MOSFETs, so other summaries are unchanged.
                let devices = if self.devices.is_empty() {
                    String::new()
                } else {
                    let devices: Vec<String> = self
                        .devices
                        .iter()
                        .take(MAX_SUMMARY_NODES)
                        .map(mos_bias_json)
                        .collect();
                    let truncated = if self.devices.len() > devices.len() {
                        format!(",\"deviceCount\":{}", self.devices.len())
                    } else {
                        String::new()
                    };
                    format!(",\"devices\":[{}]{truncated}", devices.join(","))
                };
                format!(
                    "{{\"analysis\":\"op\",\"runId\":\"{}\",{accuracy},\"nodeVoltages\":[{}]{devices}{persisted}}}",
                    escape(&self.run_id),
                    entries.join(",")
                )
            }
        }
    }
}

/// The PSS endpoint voltage of `node`: its trace value at the end of the
/// period (`tau = T`; by periodicity this equals the value at `tau = 0`).
///
/// This is the measure value under a periodic-steady-state run: a PSS
/// summary carries the converged waveform as its sweep summary (the
/// `TransientSolution` conversion in the PSS arms of `run_bound`), one
/// [`SignalSummary`] per non-ground node, and the endpoint is that
/// signal's last sample -- [`SignalSummary::last`], which the bounded
/// preview also ends on. Both driven (`pss`) and autonomous (`pss-auto`)
/// runs carry a PSS block, so both report an endpoint here; operating
/// point summaries are unaffected (they have no sweep and never reach
/// this helper's success path).
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no PSS sweep traces (a non-PSS run: no PSS
///   block, or no sweep at all, as for an operating-point summary);
/// - `node` is absent from the sweep traces (including a node dropped
///   by the [`MAX_SUMMARY_SIGNALS`] cap);
/// - the node's trace is empty;
/// - the endpoint value itself is non-finite.
pub fn pss_endpoint_node_voltage(
    summary: &SimulationSummary,
    node: &str,
) -> Result<f64, SimulationError> {
    if summary.pss.is_none() || summary.sweep.is_none() {
        return Err(SimulationError::runtime(format!(
            "summary has no PSS sweep traces for analysis '{}'; \
             pss endpoint node voltage requires a PSS run summary",
            summary.analysis
        )));
    }
    let sweep = summary.sweep.as_ref().expect("checked above");
    let signal = sweep
        .signals
        .iter()
        .find(|signal| signal.name == node)
        .ok_or_else(|| {
            SimulationError::runtime(format!("unknown node '{node}' in PSS sweep traces"))
        })?;
    if signal.samples == 0 || signal.preview.is_empty() {
        return Err(SimulationError::runtime(format!(
            "PSS sweep trace for node '{node}' is empty"
        )));
    }
    let endpoint = signal.last;
    if !endpoint.is_finite() {
        return Err(SimulationError::runtime(format!(
            "PSS endpoint voltage for node '{node}' is a non-finite value {endpoint}"
        )));
    }
    Ok(endpoint)
}

/// The HB endpoint voltage of `node`: its trace value at the end of the
/// period (`tau = T` of the HB reconstruction grid; by periodicity this
/// equals the value at `tau = 0`).
///
/// This mirrors [`pss_endpoint_node_voltage`]. An HB summary carries the
/// reconstructed waveform as its sweep summary (the `TransientSolution`
/// conversion in the HB arm of `run_bound`), one [`SignalSummary`] per
/// non-ground node, and the endpoint is that signal's last sample --
/// [`SignalSummary::last`], which the bounded preview also ends on.
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no HB sweep traces (a non-HB run: no HB
///   block, or no sweep at all, as for an operating-point summary;
///   PSS, transient, and operating-point summaries all land here);
/// - `node` is absent from the sweep traces (including a node dropped
///   by the [`MAX_SUMMARY_SIGNALS`] cap);
/// - the node's trace is empty;
/// - the endpoint value itself is non-finite.
pub fn hb_endpoint_node_voltage(
    summary: &SimulationSummary,
    node: &str,
) -> Result<f64, SimulationError> {
    if summary.hb.is_none() || summary.sweep.is_none() {
        return Err(SimulationError::runtime(format!(
            "summary has no HB sweep traces for analysis '{}'; \
             hb endpoint node voltage requires an HB run summary",
            summary.analysis
        )));
    }
    let sweep = summary.sweep.as_ref().expect("checked above");
    let signal = sweep
        .signals
        .iter()
        .find(|signal| signal.name == node)
        .ok_or_else(|| {
            SimulationError::runtime(format!("unknown node '{node}' in HB sweep traces"))
        })?;
    if signal.samples == 0 || signal.preview.is_empty() {
        return Err(SimulationError::runtime(format!(
            "HB sweep trace for node '{node}' is empty"
        )));
    }
    let endpoint = signal.last;
    if !endpoint.is_finite() {
        return Err(SimulationError::runtime(format!(
            "HB endpoint voltage for node '{node}' is a non-finite value {endpoint}"
        )));
    }
    Ok(endpoint)
}

/// The DC endpoint voltage of `node`: its trace value at the final sweep
/// sample (`dcStop`, or the clamped last sample of the core sweep).
///
/// This mirrors [`hb_endpoint_node_voltage`], adapted to the actual DC
/// summary shape: a DC summary carries no
/// [`SweepSummary`] (`sweep` is `None`); instead its [`DcSummary`] carries
/// one [`SignalSummary`] per non-ground node *except* the swept source's
/// positive node (`outputs`, built by the DC arm of `run_bound` from the
/// per-node sweep), and the swept node's own trace is summarized by
/// `minimum`/`maximum`/`final_value`, whose last-point value is
/// [`DcSummary::final_value`]. The endpoint is therefore the named
/// node's [`SignalSummary::last`] (which the bounded preview also ends
/// on), or `final_value` for the swept node itself. Both are the trace
/// value at the last sweep point.
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no DC sweep traces (a non-DC run: no DC
///   block, as for an operating-point summary; OP, transient, PSS, and
///   HB summaries all land here, never falling back to the operating
///   point voltages, a PSS/HB sweep, or the swept stimulus summary for
///   a non-swept node);
/// - `node` is absent from the DC traces (including a non-swept node
///   dropped because the circuit has more than
///   [`MAX_SUMMARY_SIGNALS`] output nodes, in which case `outputs` is
///   complete-or-absent and empty);
/// - the node's trace is empty;
/// - the endpoint value itself is non-finite.
pub fn dc_endpoint_node_voltage(
    summary: &SimulationSummary,
    node: &str,
) -> Result<f64, SimulationError> {
    let Some(dc) = summary.dc.as_ref() else {
        return Err(SimulationError::runtime(format!(
            "summary has no DC sweep traces for analysis '{}'; \
             dc endpoint node voltage requires a DC run summary",
            summary.analysis
        )));
    };
    let endpoint = if node == dc.swept_node {
        if dc.points == 0 {
            return Err(SimulationError::runtime(format!(
                "DC sweep trace for node '{node}' is empty"
            )));
        }
        dc.final_value
    } else {
        let signal = dc
            .outputs
            .iter()
            .find(|signal| signal.name == node)
            .ok_or_else(|| {
                SimulationError::runtime(format!("unknown node '{node}' in DC sweep traces"))
            })?;
        if signal.samples == 0 || signal.preview.is_empty() {
            return Err(SimulationError::runtime(format!(
                "DC sweep trace for node '{node}' is empty"
            )));
        }
        signal.last
    };
    if !endpoint.is_finite() {
        return Err(SimulationError::runtime(format!(
            "DC endpoint voltage for node '{node}' is a non-finite value {endpoint}"
        )));
    }
    Ok(endpoint)
}

/// The tran endpoint voltage of `node`: its trace value at the final
/// sample (`t = stop_time` on the fixed-step output grid; the clamped
/// final landing sample of an adaptive run).
///
/// This mirrors [`hb_endpoint_node_voltage`], adapted to the actual
/// tran summary shape: a tran summary carries no tran-specific block
/// (there is no `TranSummary`; fixed-step runs carry no `adaptive`
/// block either), so the strict gate is the analysis name itself --
/// `analysis == "tran"` -- together with a sweep summary. A tran
/// summary carries the waveform as its sweep summary (the
/// `TransientSolution` conversion in the Tran arm of `run_bound`, for
/// both fixed-step and adaptive runs), one [`SignalSummary`] per
/// non-ground node, and the endpoint is that signal's last sample --
/// [`SignalSummary::last`], which the bounded preview also ends on.
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no tran sweep traces (a non-tran run: a
///   different analysis name, or no sweep at all, as for an
///   operating-point summary; OP, DC, PSS, and HB summaries all land
///   here, never falling back to the operating point voltages, a DC
///   summary, or a PSS/HB sweep whose traces look similar);
/// - `node` is absent from the sweep traces (including a node dropped
///   by the [`MAX_SUMMARY_SIGNALS`] cap);
/// - the node's trace is empty;
/// - the endpoint value itself is non-finite.
pub fn tran_endpoint_node_voltage(
    summary: &SimulationSummary,
    node: &str,
) -> Result<f64, SimulationError> {
    if summary.analysis != "tran" || summary.sweep.is_none() {
        return Err(SimulationError::runtime(format!(
            "summary has no tran sweep traces for analysis '{}'; \
             tran endpoint node voltage requires a tran run summary",
            summary.analysis
        )));
    }
    let sweep = summary.sweep.as_ref().expect("checked above");
    let signal = sweep
        .signals
        .iter()
        .find(|signal| signal.name == node)
        .ok_or_else(|| {
            SimulationError::runtime(format!("unknown node '{node}' in tran sweep traces"))
        })?;
    if signal.samples == 0 || signal.preview.is_empty() {
        return Err(SimulationError::runtime(format!(
            "tran sweep trace for node '{node}' is empty"
        )));
    }
    let endpoint = signal.last;
    if !endpoint.is_finite() {
        return Err(SimulationError::runtime(format!(
            "tran endpoint voltage for node '{node}' is a non-finite value {endpoint}"
        )));
    }
    Ok(endpoint)
}

/// The AC magnitude of `node`: `|V(node)|` at the single requested
/// frequency of an AC measure run.
///
/// This is the measure value under an AC experiment: the magnitude
/// `|V(measure_node)|` at the single requested frequency (`acFreq` in a
/// saved experiment spec), read from the run's magnitude signal. This
/// definition is the documented invented-but-precise measure semantics
/// for the AC mode, in the same precedent as the waveform family stats:
/// the magnitude at the requested frequency, never an interpolation
/// between swept frequencies and never a fallback to another analysis.
///
/// The summary shape it adapts to, read from the landed code: there is
/// no AC-specific summary block (no `AcSummary`; the
/// [`SimulationSummary`] blocks are DC, sweep, noise, PSS, HB, and
/// adaptive), so the strict gate mirrors
/// [`tran_endpoint_node_voltage`]'s -- the analysis name itself
/// (`analysis == "ac"`) together with a sweep summary. The AC arm of
/// `run_bound` feeds `Circuit::ac_results_with_accuracy` (the sweep API)
/// through `result_set_summary` into that sweep: one signal per
/// non-ground node named `<node>|mag|` with unit `V`, whose axis is the
/// log-spaced frequency vector and whose values are the magnitudes of
/// the complex node voltage at each swept frequency point.
///
/// The single-point bound: [`Analysis::Ac`] is a sweep
/// (`start_frequency`/`stop_frequency`/`points`, log-spaced), and this
/// helper carries no frequency argument with which to select among
/// swept points -- inventing an interpolation or a nearest-point rule
/// would state a measure value no run defined. It therefore succeeds
/// only when the node's magnitude trace carries exactly one sample: the
/// single-frequency run a measure surface builds as
/// `start_frequency == stop_frequency == acFreq` with `points == 1`
/// (the core's `ac_frequencies` returns the single start frequency for
/// one point), where that one sample is the magnitude at `acFreq`. A
/// multi-point magnitude trace is a named error, never a silently
/// chosen endpoint.
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no AC sweep traces (a non-AC run: a different
///   analysis name, or no sweep at all, as for an operating-point
///   summary; OP, DC, tran, PSS, and HB summaries all land here, never
///   falling back to operating-point voltages, a DC summary, or a
///   tran/PSS/HB sweep whose traces look similar);
/// - `node` has no `<node>|mag|` magnitude signal in the sweep traces
///   (including a node dropped by the [`MAX_SUMMARY_SIGNALS`] cap, and
///   a plainly named trace: only the `|mag|` signal counts);
/// - the node's magnitude trace is empty;
/// - the node's magnitude trace carries more than one point (see the
///   single-point bound above);
/// - the magnitude value itself is non-finite.
pub fn ac_node_magnitude(summary: &SimulationSummary, node: &str) -> Result<f64, SimulationError> {
    if summary.analysis != "ac" || summary.sweep.is_none() {
        return Err(SimulationError::runtime(format!(
            "summary has no AC sweep traces for analysis '{}'; \
             ac node magnitude requires an AC run summary",
            summary.analysis
        )));
    }
    let sweep = summary.sweep.as_ref().expect("checked above");
    let signal_name = format!("{node}|mag|");
    let signal = sweep
        .signals
        .iter()
        .find(|signal| signal.name == signal_name)
        .ok_or_else(|| {
            SimulationError::runtime(format!(
                "unknown node '{node}' in AC sweep traces \
                 (expected magnitude signal '{signal_name}')"
            ))
        })?;
    if signal.samples == 0 || signal.preview.is_empty() {
        return Err(SimulationError::runtime(format!(
            "AC magnitude trace for node '{node}' ('{signal_name}') is empty"
        )));
    }
    if signal.samples != 1 {
        return Err(SimulationError::runtime(format!(
            "AC magnitude trace for node '{node}' ('{signal_name}') has {} points; \
             ac node magnitude measure supports only single-frequency summaries \
             (exactly one point)",
            signal.samples
        )));
    }
    let magnitude = signal.last;
    if !magnitude.is_finite() {
        return Err(SimulationError::runtime(format!(
            "AC magnitude for node '{node}' is a non-finite value {magnitude}"
        )));
    }
    Ok(magnitude)
}

/// The output-referred noise density of `node`: the noise density at the
/// single requested frequency of a noise measure run, in V/sqrt(Hz).
///
/// This is the measure value under a noise experiment: the
/// output-referred noise density at the measure node at the single
/// requested frequency (`noiseFreq` in a saved experiment spec). This
/// definition is the documented invented-but-precise measure semantics
/// for the noise mode, in the same precedent as [`ac_node_magnitude`]:
/// the density at the requested frequency, never an interpolation
/// between swept frequencies and never a fallback to another analysis.
///
/// The stored quantity it derives from, read from the landed code: the
/// core noise analysis stores a one-sided power spectral density
/// (`NoiseResult::output_density` in `noise.rs`, documented there as
/// V^2/Hz at the output node, `S_out(f) = sum_i |Z_i(f)|^2 S_i(f)`), and
/// the Noise arm of `run_bound` carries it in the sweep as the
/// `outputDensity` signal with unit `V^2/Hz` (the unit the persisted
/// result set records for the same signal). The helper therefore
/// returns `sqrt(psd)` -- the square root of that stored PSD -- in
/// `V/sqrt(Hz)`, not the stored V^2/Hz value itself.
///
/// The summary shape it adapts to, read from the landed code: a noise
/// summary carries a [`NoiseSummary`] block (`summary.noise`, with the
/// output node, the input source, and the two integrated variances --
/// no per-node traces, and no other node's density) together with a
/// sweep summary holding the `outputDensity` (V^2/Hz) and
/// `inputReferred` signals over the log-spaced frequency axis. The
/// strict gate is therefore the block's presence together with a sweep
/// (mirroring [`pss_endpoint_node_voltage`]), and the only node with a
/// defined density is the block's `output_node`: the core noise
/// analysis computes densities at that one output node only, so any
/// other node -- including a circuit node the run never measured at --
/// is the named unknown-node refusal. The `inputReferred` signal is
/// never read here: this measure is output-referred by definition.
///
/// The single-point bound: [`Analysis::Noise`] is a sweep
/// (`start_frequency`/`stop_frequency`/`points`, log-spaced through the
/// core's `ac_frequencies`), and this helper carries no frequency
/// argument with which to select among swept points -- inventing an
/// interpolation or a nearest-point rule would state a measure value
/// no run defined. It therefore succeeds only when the `outputDensity`
/// trace carries exactly one sample: the single-frequency run a
/// measure surface builds as `start_frequency == stop_frequency ==
/// noiseFreq` with `points == 1` (the core's `ac_frequencies` returns
/// the single start frequency for one point), where that one sample's
/// PSD is the density at `noiseFreq`. A multi-point density trace is a
/// named error, never a silently chosen endpoint.
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no noise sweep traces (a non-noise run: no
///   noise block, or no sweep at all, as for an operating-point
///   summary; OP, DC, tran, PSS, HB, and AC summaries all land here,
///   never falling back to operating-point voltages, a DC summary, an
///   AC magnitude trace, or the `inputReferred` signal);
/// - `node` is not the noise block's output node, or the sweep carries
///   no `outputDensity` signal (only the output node's density was
///   computed by the run);
/// - the density trace is empty;
/// - the density trace carries more than one point (see the
///   single-point bound above);
/// - the density value itself is non-finite (a non-finite stored PSD,
///   or a negative stored PSD whose square root is not finite).
pub fn noise_node_density(summary: &SimulationSummary, node: &str) -> Result<f64, SimulationError> {
    if summary.noise.is_none() || summary.sweep.is_none() {
        return Err(SimulationError::runtime(format!(
            "summary has no noise sweep traces for analysis '{}'; \
             noise node density requires a noise run summary",
            summary.analysis
        )));
    }
    let noise = summary.noise.as_ref().expect("checked above");
    let sweep = summary.sweep.as_ref().expect("checked above");
    let signal = sweep
        .signals
        .iter()
        .find(|signal| signal.name == "outputDensity");
    if node != noise.output_node || signal.is_none() {
        return Err(SimulationError::runtime(format!(
            "unknown node '{node}' in noise sweep traces \
             (expected output node '{}' with density signal 'outputDensity')",
            noise.output_node
        )));
    }
    let signal = signal.expect("checked above");
    if signal.samples == 0 || signal.preview.is_empty() {
        return Err(SimulationError::runtime(format!(
            "noise density trace for node '{node}' ('outputDensity') is empty"
        )));
    }
    if signal.samples != 1 {
        return Err(SimulationError::runtime(format!(
            "noise density trace for node '{node}' ('outputDensity') has {} points; \
             noise node density measure supports only single-frequency summaries \
             (exactly one point)",
            signal.samples
        )));
    }
    // The stored sample is the output PSD in V^2/Hz; the measure value
    // is its square root, the density in V/sqrt(Hz) (see above).
    let density = signal.last.sqrt();
    if !density.is_finite() {
        return Err(SimulationError::runtime(format!(
            "noise density for node '{node}' is a non-finite value {density}"
        )));
    }
    Ok(density)
}

/// The output-referred periodic noise density of `node`: the periodic
/// noise density at the single requested frequency of a PNoise
/// measure run, in V/sqrt(Hz).
///
/// This is the measure value under a PNoise experiment: the
/// output-referred periodic noise density at the measure node at the
/// single requested frequency (`pnoiseFreq` in a saved experiment
/// spec). This definition is the documented invented-but-precise
/// measure semantics for the PNoise mode, in the same precedent as
/// [`ac_node_magnitude`] and [`noise_node_density`]: the density at
/// the requested frequency, never an interpolation between swept
/// frequencies and never a fallback to another analysis.
///
/// The stored quantity it derives from, read from the landed code:
/// the core periodic-noise analysis stores the full-mode one-sided
/// output noise power density (`PnoiseSolution::output_density` in
/// `pnoise.rs`, documented there as V^2/Hz at the output node, all
/// cyclostationary cross terms included), and the Pnoise arm of
/// `run_bound` carries it in the sweep as the `outputDensity` signal
/// with unit `V^2/Hz` (the unit the persisted result set records for
/// the same signal). The helper therefore returns `sqrt(psd)` --
/// the square root of that stored PSD -- in `V/sqrt(Hz)`, not the
/// stored V^2/Hz value itself.
///
/// The summary shape it adapts to, read from the landed code: a
/// PNoise summary carries a [`PnoiseSummary`] block
/// (`summary.pnoise`, with the resolved output node among its
/// counters -- no per-node traces, and no other node's density)
/// together with a sweep summary holding the single `outputDensity`
/// (V^2/Hz) signal over the output-frequency axis. The strict gate
/// is therefore the block's presence together with a sweep
/// (mirroring [`noise_node_density`]), and the only node with a
/// defined density is the block's `output_node`: the core periodic
/// noise analysis computes densities at that one output node only,
/// so any other node -- including a circuit node the run never
/// measured at -- is the named unknown-node refusal.
///
/// The single-point bound: [`Analysis::Pnoise`] is a sweep
/// (`start_frequency`/`stop_frequency`/`points`, log-spaced through
/// the core's `ac_frequencies`), and this helper carries no
/// frequency argument with which to select among swept points --
/// inventing an interpolation or a nearest-point rule would state a
/// measure value no run defined. It therefore succeeds only when
/// the `outputDensity` trace carries exactly one sample: the
/// single-frequency run a measure surface builds as
/// `start_frequency == stop_frequency == pnoiseFreq` with
/// `points == 1` (the core's `ac_frequencies` returns the single
/// start frequency for one point), where that one sample's PSD is
/// the density at `pnoiseFreq`. A multi-point density trace is a
/// named error, never a silently chosen endpoint. The helper itself
/// is node-agnostic beyond the gate: surfaces set the run's output
/// node to the measure node per evaluation (as the noise surfaces
/// do), so any node can be the defined one.
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no PNoise sweep traces (a non-PNoise run:
///   no PNoise block, or no sweep at all, as for an operating-point
///   summary; OP, DC, tran, PSS, HB, AC, PAC, PXF, and noise
///   summaries all land here, never falling back to operating-point
///   voltages, a DC summary, an AC magnitude trace, or the ordinary
///   noise `outputDensity` signal);
/// - `node` is not the PNoise block's output node, or the sweep
///   carries no `outputDensity` signal (only the output node's
///   density was computed by the run);
/// - the density trace is empty;
/// - the density trace carries more than one point (see the
///   single-point bound above);
/// - the density value itself is non-finite (a non-finite stored
///   PSD, or a negative stored PSD whose square root is not finite).
pub fn pnoise_node_density(
    summary: &SimulationSummary,
    node: &str,
) -> Result<f64, SimulationError> {
    if summary.pnoise.is_none() || summary.sweep.is_none() {
        return Err(SimulationError::runtime(format!(
            "summary has no PNoise sweep traces for analysis '{}'; \
             pnoise node density requires a PNoise run summary",
            summary.analysis
        )));
    }
    let pnoise = summary.pnoise.as_ref().expect("checked above");
    let sweep = summary.sweep.as_ref().expect("checked above");
    let signal = sweep
        .signals
        .iter()
        .find(|signal| signal.name == "outputDensity");
    if node != pnoise.output_node || signal.is_none() {
        return Err(SimulationError::runtime(format!(
            "unknown node '{node}' in PNoise sweep traces \
             (expected output node '{}' with density signal 'outputDensity')",
            pnoise.output_node
        )));
    }
    let signal = signal.expect("checked above");
    if signal.samples == 0 || signal.preview.is_empty() {
        return Err(SimulationError::runtime(format!(
            "PNoise density trace for node '{node}' ('outputDensity') is empty"
        )));
    }
    if signal.samples != 1 {
        return Err(SimulationError::runtime(format!(
            "PNoise density trace for node '{node}' ('outputDensity') has {} points; \
             pnoise node density measure supports only single-frequency summaries \
             (exactly one point)",
            signal.samples
        )));
    }
    // The stored sample is the periodic output PSD in V^2/Hz; the
    // measure value is its square root, the density in V/sqrt(Hz)
    // (see above).
    let density = signal.last.sqrt();
    if !density.is_finite() {
        return Err(SimulationError::runtime(format!(
            "PNoise density for node '{node}' is a non-finite value {density}"
        )));
    }
    Ok(density)
}

/// The input-referred periodic noise density of `node`: the
/// pair-referred periodic noise density at the single requested
/// frequency of a PNoise referral measure run, in probe-referred
/// units (`V/sqrt(Hz)` for a voltage-source probe, `A/sqrt(Hz)` for
/// a current-source probe).
///
/// This is the measure value under a PNoise experiment with input
/// referral on: the input-referred periodic noise density at the
/// measure node at the single requested frequency (`pnoiseFreq` in
/// a saved experiment spec, with the referral probe/sideband named
/// by `pnoiseInputSource`/`pnoiseConversionSideband`). This
/// definition is the documented invented-but-precise measure
/// semantics for the referred PNoise mode, in the same precedent
/// as [`pnoise_node_density`] and [`noise_node_density`]: the
/// referred density at the requested frequency, never an
/// interpolation between swept frequencies and never a fallback to
/// the output-referred density or to another analysis.
///
/// The stored quantity it derives from, read from the landed code:
/// with referral on the core stores the pair-referred one-sided
/// power spectral density (`PnoiseSolution::input_referred` in
/// `pnoise.rs`, the FULL output density at each output frequency
/// divided by `|G_{p,κ}(f_in)|^2` over the derived axis
/// `f_in = f_out - κ*f0`), and the Pnoise arm of `run_bound`
/// carries it in the summary sweep as the second, `inputReferred`
/// signal (unit `V^2/Hz` for a voltage probe, `A^2/Hz` for a
/// current probe, via `source_noise_unit` on the bound circuit).
/// The persisted result set carries the same values normatively
/// on the derived `f_in` axis; the summary preview is deliberately
/// index-aligned on the OUTPUT axis (`pnoise_summary`: preview
/// index `i` pairs the output-axis coordinate with
/// `input_referred[i]`, whose normative frequency is `f_in,i`).
/// Experiments read summaries only (like every measure helper
/// here), so this helper reads the summary preview. On the
/// single-frequency run a measure surface builds
/// (`start == stop == pnoiseFreq`, one point) the preview carries
/// exactly that one referred sample, so `first` is that sample.
/// The helper therefore returns `sqrt(first)` -- the square root
/// of the stored referred PSD -- in probe-referred units, not the
/// stored squared value itself.
///
/// Probe kind and units: [`PnoiseSummary::input_source`] carries
/// only the bound probe NAME, not its element kind, so this
/// helper cannot (and does not) distinguish a voltage probe from
/// a current probe; the returned value is `sqrt(referred PSD)` in
/// probe-referred units -- `V/sqrt(Hz)` for a voltage probe,
/// `A/sqrt(Hz)` for a current probe (the probe element kind, and
/// hence the displayed unit, is discoverable only from the bound
/// circuit / the signal's stored `V^2/Hz` vs `A^2/Hz` unit, which
/// the surfaces that bind the circuit know).
///
/// The summary shape it adapts to, read from the landed code: a
/// referral-on PNoise summary carries a [`PnoiseSummary`] block
/// (`summary.pnoise`, `input_source = Some(..)`, the resolved
/// output node among its counters -- no per-node traces) together
/// with a sweep summary holding the `outputDensity` signal and
/// the index-aligned `inputReferred` preview signal. The strict
/// gate is therefore the block's presence together with a sweep
/// AND the block's `input_source` being present (referral on),
/// and the only node with a defined referred density is the
/// block's `output_node`: the core periodic noise analysis
/// computes densities at that one output node only, so any other
/// node -- including a circuit node the run never measured at --
/// is the named unknown-node refusal. Experiments measure at the
/// output node by construction (the surface sets the run's output
/// node to the measure node per evaluation, exactly as for
/// [`pnoise_node_density`]); the helper still enforces the gate.
///
/// The single-point bound mirrors [`pnoise_node_density`]:
/// [`Analysis::Pnoise`] is a sweep and this helper carries no
/// frequency argument with which to select among swept points --
/// inventing an interpolation or a nearest-point rule would state
/// a measure value no run defined. It therefore succeeds only
/// when the `inputReferred` trace carries exactly one sample: the
/// single-frequency run a measure surface builds as
/// `start_frequency == stop_frequency == pnoiseFreq` with
/// `points == 1`, where that one sample's referred PSD is the
/// density at `pnoiseFreq` (index-aligned preview and derived
/// axis coincide in count). A multi-point referred trace is a
/// named error, never a silently chosen endpoint.
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no PNoise referral traces (a non-PNoise
///   run: no PNoise block, or no sweep at all, as for an
///   operating-point summary; OP, DC, tran, PSS, HB, AC, PAC, PXF,
///   and noise summaries all land here, never falling back to
///   operating-point voltages, an AC magnitude trace, or the
///   ordinary noise `inputReferred` signal);
/// - referral is off (`input_source` is `None` on the PNoise
///   block): a DISTINCT named refusal, never the no-traces refusal
///   conflated and never a fallback to `outputDensity`;
/// - `node` is not the PNoise block's output node, or the sweep
///   carries no `inputReferred` signal (only the output node's
///   referred density was computed by the run, and only with
///   referral on);
/// - the referred trace is empty;
/// - the referred trace carries more than one point (see the
///   single-point bound above);
/// - the referred value itself is non-finite (a non-finite stored
///   referred PSD, or a negative stored value whose square root
///   is not finite).
pub fn pnoise_referred_density(
    summary: &SimulationSummary,
    node: &str,
) -> Result<f64, SimulationError> {
    if summary.pnoise.is_none() || summary.sweep.is_none() {
        return Err(SimulationError::runtime(format!(
            "summary has no PNoise referral traces for analysis '{}'; \
             pnoise referred density requires a PNoise run summary",
            summary.analysis
        )));
    }
    let pnoise = summary.pnoise.as_ref().expect("checked above");
    let sweep = summary.sweep.as_ref().expect("checked above");
    if pnoise.input_source.is_none() {
        return Err(SimulationError::runtime(format!(
            "PNoise referral is off for analysis '{}' (input_source is None); \
             pnoise referred density requires a PNoise run with input referral \
             on (input_source present)",
            summary.analysis
        )));
    }
    let signal = sweep
        .signals
        .iter()
        .find(|signal| signal.name == "inputReferred");
    if node != pnoise.output_node || signal.is_none() {
        return Err(SimulationError::runtime(format!(
            "unknown node '{node}' in PNoise sweep traces \
             (expected output node '{}' with density signal 'inputReferred')",
            pnoise.output_node
        )));
    }
    let signal = signal.expect("checked above");
    if signal.samples == 0 || signal.preview.is_empty() {
        return Err(SimulationError::runtime(format!(
            "PNoise referred density trace for node '{node}' ('inputReferred') is empty"
        )));
    }
    if signal.samples != 1 {
        return Err(SimulationError::runtime(format!(
            "PNoise referred density trace for node '{node}' ('inputReferred') has {} points; \
             pnoise referred density measure supports only single-frequency summaries \
             (exactly one point)",
            signal.samples
        )));
    }
    // The stored sample is the pair-referred PSD (V^2/Hz for a
    // voltage probe, A^2/Hz for a current probe); the measure
    // value is its square root, the density in probe-referred
    // units (see above). Exactly one point was enforced above, so
    // `first` is that sample (and equals `last`).
    let density = signal.first.sqrt();
    if !density.is_finite() {
        return Err(SimulationError::runtime(format!(
            "PNoise referred density for node '{node}' is a non-finite value {density}"
        )));
    }
    Ok(density)
}

/// The `k = 0` PAC magnitude of `node` at the first input frequency:
/// `|V(node)|` of the `k = 0` sideband at `start_frequency` of a PAC
/// measure run.
///
/// This is the measure value under a PAC experiment: the `k = 0`
/// sideband magnitude at the measure node at the first input
/// frequency, read from the PAC summary sweep preview signal
/// `<node>|mag|`. This definition is the documented
/// invented-but-precise measure semantics for the PAC mode, in the
/// same precedent as [`ac_node_magnitude`] and
/// [`noise_node_density`]: the `k = 0` magnitude at the first input
/// frequency, never an interpolation between swept frequencies and
/// never a fallback to another sideband or another analysis.
///
/// The summary shape it adapts to, read from the landed code: a PAC
/// summary carries a [`PacSummary`] block (`summary.pac`, with the LO
/// period, harmonic count, resolved input source, and convergence
/// counters -- no per-sideband traces) together with a sweep summary
/// holding one `<node>|mag|` signal per non-ground node over the
/// input-frequency axis, built by `pac_k0_summary` in the PAC arm of
/// `run_bound` from the `k = 0` sideband magnitudes (`<node>|mag|`
/// is the AC precedent in preview form; the persisted result set
/// carries every sideband as `<node>|sb{k:+d}|mag|`, which this
/// helper never reads). The strict gate is therefore the block's
/// presence together with a sweep (mirroring
/// [`noise_node_density`]).
///
/// First-frequency semantics, pinned to the code: the PAC arm builds
/// the input-frequency axis with the core's `ac_frequencies`
/// (`start_frequency`/`stop_frequency`/`points`, log-spaced), whose
/// first element is exactly `start_frequency` (index 0 is the start
/// endpoint; a single point is `[start]`). `pac_k0_summary` feeds
/// those frequencies and the per-frequency `k = 0` magnitudes to
/// `signal_summary`, whose `first` is `values.first()` -- the
/// magnitude at the first input frequency -- and whose bounded
/// `preview` is built by `sample_indices`, which always includes
/// index 0 (the `kept == 1` case returns `[0]`, and the striding
/// case maps preview index 0 to sample index 0), so `preview[0]` is
/// provably `(axis[0], first)`: the preview downsampling can never
/// drop or replace the first point. This helper therefore returns
/// [`SignalSummary::first`], the first-frequency sample, and --
/// unlike the single-frequency AC/noise helpers -- carries no
/// multi-point refusal: the preview is multi-point by design, and
/// the first sample is defined at every point count.
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no PAC sweep traces (a non-PAC run: no PAC
///   block, or no sweep at all, as for an operating-point summary;
///   OP, DC, tran, PSS, HB, AC, and noise summaries all land here,
///   never falling back to operating-point voltages, a DC summary,
///   or a tran/PSS/HB/AC sweep whose traces look similar);
/// - `node` has no `<node>|mag|` magnitude signal in the sweep
///   traces (including a node dropped by the
///   [`MAX_SUMMARY_SIGNALS`] cap, and a plainly named trace: only
///   the `k = 0` preview magnitude signal counts);
/// - the node's magnitude trace is empty;
/// - the first-frequency magnitude value itself is non-finite.
pub fn pac_k0_node_magnitude(
    summary: &SimulationSummary,
    node: &str,
) -> Result<f64, SimulationError> {
    if summary.pac.is_none() || summary.sweep.is_none() {
        return Err(SimulationError::runtime(format!(
            "summary has no PAC sweep traces for analysis '{}'; \
             pac k=0 node magnitude requires a PAC run summary",
            summary.analysis
        )));
    }
    let sweep = summary.sweep.as_ref().expect("checked above");
    let signal_name = format!("{node}|mag|");
    let signal = sweep
        .signals
        .iter()
        .find(|signal| signal.name == signal_name)
        .ok_or_else(|| {
            SimulationError::runtime(format!(
                "unknown node '{node}' in PAC sweep traces \
                 (expected magnitude signal '{signal_name}')"
            ))
        })?;
    if signal.samples == 0 || signal.preview.is_empty() {
        return Err(SimulationError::runtime(format!(
            "PAC k=0 magnitude trace for node '{node}' ('{signal_name}') is empty"
        )));
    }
    // `first` is provably the first-frequency sample and equals
    // `preview[0].1` (see the docs above); multi-point previews are
    // the design here, so no single-point bound applies.
    let magnitude = signal.first;
    if !magnitude.is_finite() {
        return Err(SimulationError::runtime(format!(
            "PAC k=0 magnitude for node '{node}' is a non-finite value {magnitude}"
        )));
    }
    Ok(magnitude)
}

/// The first-probe `k = 0` PXF magnitude of `node` at the first input
/// frequency: `|V(node)|` of the first probe's `k = 0` sideband at
/// `start_frequency` of a PXF measure run.
///
/// This is the measure value under a PXF experiment: the first
/// probe's `k = 0` sideband magnitude at the measure node at the
/// first input frequency, read from the PXF summary sweep preview
/// signal `<node>|mag|`. This definition is the documented
/// invented-but-precise measure semantics for the PXF mode, in the
/// same precedent as [`pac_k0_node_magnitude`], [`ac_node_magnitude`]
/// and [`noise_node_density`]: the first probe's `k = 0` magnitude at
/// the first input frequency, never an interpolation between swept
/// frequencies, never another probe's column, and never a fallback
/// to another sideband or another analysis.
///
/// The summary shape it adapts to, read from the landed code: a PXF
/// summary carries a [`PxfSummary`] block (`summary.pxf`, with the LO
/// period, harmonic count, resolved probe list, input-point count,
/// and convergence counters -- no per-sideband traces) together with
/// a sweep summary holding one `<node>|mag|` signal per non-ground
/// node over the input-frequency axis, built by `pxf_k0_summary` in
/// the PXF arm of `run_bound` from the FIRST probe's (list order)
/// `k = 0` sideband magnitudes (`<node>|mag|` is the PAC preview
/// contract; the persisted result set carries every probe and
/// sideband as `{probe}|<node>|sb{k:+d}|mag|`, which this helper
/// never reads). The strict gate is therefore the block's presence
/// together with a sweep (mirroring [`pac_k0_node_magnitude`]).
///
/// First-probe / first-frequency semantics, pinned to the code: the
/// PXF arm builds the input-frequency axis with the core's
/// `ac_frequencies` (`start_frequency`/`stop_frequency`/`points`,
/// log-spaced), whose first element is exactly `start_frequency`
/// (index 0 is the start endpoint; a single point is `[start]`).
/// `pxf_k0_summary` feeds those frequencies and the first probe's
/// per-frequency `k = 0` magnitudes to `signal_summary`, whose
/// `first` is `values.first()` -- the first probe's magnitude at the
/// first input frequency -- and whose bounded `preview` is built by
/// `sample_indices`, which always includes index 0 (the `kept == 1`
/// case returns `[0]`, and the striding case maps preview index 0 to
/// sample index 0), so `preview[0]` is provably `(axis[0], first)`:
/// the preview downsampling can never drop or replace the first
/// point. This helper therefore returns [`SignalSummary::first`],
/// the first-probe first-frequency sample, and -- like
/// [`pac_k0_node_magnitude`] -- carries no multi-point refusal: the
/// preview is multi-point by design, and the first sample is defined
/// at every point count. The preview is first-probe only by the
/// landed contract, so a second probe's magnitudes are never read
/// here (they live only in the persisted result set and in an
/// independent single-probe PAC run).
///
/// Every failure is a named [`SimulationErrorKind::Runtime`] error,
/// never a silent `NaN` or fallback value:
///
/// - the summary carries no PXF sweep traces (a non-PXF run: no PXF
///   block, or no sweep at all, as for an operating-point summary;
///   OP, DC, tran, PSS, HB, AC, PAC, and noise summaries all land
///   here, never falling back to operating-point voltages, a DC
///   summary, a PAC preview (which carries the same `<node>|mag|`
///   names), or a tran/PSS/HB/AC sweep whose traces look similar);
/// - `node` has no `<node>|mag|` magnitude signal in the sweep
///   traces (including a node dropped by the
///   [`MAX_SUMMARY_SIGNALS`] cap, and a plainly named trace: only
///   the first probe's `k = 0` preview magnitude signal counts);
/// - the node's magnitude trace is empty;
/// - the first-probe first-frequency magnitude value itself is
///   non-finite.
pub fn pxf_first_k0_node_magnitude(
    summary: &SimulationSummary,
    node: &str,
) -> Result<f64, SimulationError> {
    if summary.pxf.is_none() || summary.sweep.is_none() {
        return Err(SimulationError::runtime(format!(
            "summary has no PXF sweep traces for analysis '{}'; \
             pxf first-probe k=0 node magnitude requires a PXF run summary",
            summary.analysis
        )));
    }
    let sweep = summary.sweep.as_ref().expect("checked above");
    let signal_name = format!("{node}|mag|");
    let signal = sweep
        .signals
        .iter()
        .find(|signal| signal.name == signal_name)
        .ok_or_else(|| {
            SimulationError::runtime(format!(
                "unknown node '{node}' in PXF sweep traces \
                 (expected magnitude signal '{signal_name}')"
            ))
        })?;
    if signal.samples == 0 || signal.preview.is_empty() {
        return Err(SimulationError::runtime(format!(
            "PXF first-probe k=0 magnitude trace for node '{node}' ('{signal_name}') is empty"
        )));
    }
    // `first` is provably the first-probe first-frequency sample and
    // equals `preview[0].1` (see the docs above); multi-point
    // previews are the design here, so no single-point bound applies.
    let magnitude = signal.first;
    if !magnitude.is_finite() {
        return Err(SimulationError::runtime(format!(
            "PXF first-probe k=0 magnitude for node '{node}' is a non-finite value {magnitude}"
        )));
    }
    Ok(magnitude)
}

/// One bounded signal as JSON: statistics plus the strided preview.
fn signal_json(signal: &SignalSummary) -> String {
    let preview = signal
        .preview
        .iter()
        .map(|(axis, value)| format!("[{},{}]", format_voltage(*axis), format_voltage(*value)))
        .collect::<Vec<_>>();
    format!(
        "{{\"name\":\"{}\",\"unit\":\"{}\",\"samples\":{},\"min\":{},\"max\":{},\
\"first\":{},\"last\":{},\"preview\":[{}]}}",
        escape(&signal.name),
        escape(&signal.unit),
        signal.samples,
        format_voltage(signal.minimum),
        format_voltage(signal.maximum),
        format_voltage(signal.first),
        format_voltage(signal.last),
        preview.join(",")
    )
}

/// Bounded statistics and preview of one signal over a shared axis.
fn signal_summary(name: &str, unit: &str, axis: &[f64], values: &[f64]) -> SignalSummary {
    let samples = axis.len().min(values.len());
    let values = &values[..samples];
    let preview = sample_indices(samples, MAX_SUMMARY_POINTS)
        .into_iter()
        .map(|index| (axis[index], values[index]))
        .collect();
    SignalSummary {
        name: name.to_string(),
        unit: unit.to_string(),
        samples,
        minimum: values.iter().copied().fold(f64::INFINITY, f64::min),
        maximum: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        first: values.first().copied().unwrap_or(0.0),
        last: values.last().copied().unwrap_or(0.0),
        preview,
    }
}

/// Uniform-stride indices into `len` samples: at most `maximum`, with the
/// first and last indices always included.
fn sample_indices(len: usize, maximum: usize) -> Vec<usize> {
    if len == 0 || maximum == 0 {
        return Vec::new();
    }
    let kept = len.min(maximum);
    if kept == 1 {
        return vec![0];
    }
    (0..kept)
        .map(|index| ((index as f64) * ((len - 1) as f64) / ((kept - 1) as f64)).round() as usize)
        .collect()
}

/// The unit of a PAC sideband magnitude for the probe `source`:
/// `V` for a voltage-source probe (the unit phasor is in volts),
/// `V/A` for a current-source probe (the unit phasor is in
/// amperes). The probe element kind comes from the bound circuit;
/// `periodic_ac` has already rejected a non-source probe by name,
/// so the fallback is unreachable on a successful run.
fn pac_probe_unit(circuit: &Circuit, source: &str) -> &'static str {
    for element in circuit.elements() {
        match element {
            Element::VoltageSource { name, .. } if name == source => return "V",
            Element::CurrentSource { name, .. } if name == source => return "V/A",
            _ => {}
        }
    }
    "V"
}

/// The unit of a noise density referred to `source`: V^2/Hz for a voltage
/// source, A^2/Hz for a current source.
fn source_noise_unit(circuit: &Circuit, source: &str) -> &'static str {
    for element in circuit.elements() {
        match element {
            Element::VoltageSource { name, .. } if name == source => return "V^2/Hz",
            Element::CurrentSource { name, .. } if name == source => return "A^2/Hz",
            _ => {}
        }
    }
    "1/Hz"
}

fn mos_bias_json(bias: &MosBias) -> String {
    let values: Vec<String> = [
        ("id", bias.id),
        ("vgs", bias.vgs),
        ("vds", bias.vds),
        ("vbs", bias.vbs),
        ("vth", bias.vth),
        ("vdsat", bias.vdsat),
        ("gm", bias.gm),
        ("gds", bias.gds),
        ("gmb", bias.gmb),
    ]
    .iter()
    .map(|(key, value)| format!("\"{key}\":{}", format_voltage(*value)))
    .collect();
    format!(
        "{{\"name\":\"{}\",\"region\":\"{}\",\"reversed\":{},{}}}",
        escape(&bias.name),
        bias.region.name(),
        bias.reversed,
        values.join(",")
    )
}

fn format_voltage(value: f64) -> String {
    // run_simulation rejects non-finite values before a summary exists.
    significant(value, VOLTAGE_DIGITS).unwrap_or_else(|_| "null".to_string())
}

/// The built-in structural device package selected by name.
pub fn device_package(name: &str) -> Option<DevicePackage> {
    match name {
        "sky130_style" => Some(DevicePackage::sky130_style()),
        "gf180_style" => Some(DevicePackage::gf180_style()),
        _ => None,
    }
}

/// The built-in compact device-model package selected by name.
pub fn device_model_package(name: &str) -> Option<DeviceModelPackage> {
    match name {
        "open_demo_level1" => Some(DeviceModelPackage::open_demo_level1()),
        "open_demo_bsim4" => Some(DeviceModelPackage::open_demo_bsim4()),
        _ => None,
    }
}

/// The native Level-1 model for a MOSFET device declared by `package`.
///
/// A name that is not a MOSFET device of the package has no model.
pub fn mosfet_model(package: &DevicePackage, name: &str) -> Option<MosfetModel> {
    match package.device(name)?.kind {
        // Electron mobility is higher than hole mobility, so the n-channel
        // demo card is the stronger one (issue #21); PMOS devices are drawn
        // wider to compensate. Both demo cards carry the documented demo
        // gate/junction capacitances, so transient timing through this
        // package is not a series of DC solves.
        icstudio_pdk::PrimitiveDeviceKind::Nmos => {
            Some(MosfetModel::nmos(0.4, 2e-3).with_demo_capacitances())
        }
        icstudio_pdk::PrimitiveDeviceKind::Pmos => {
            Some(MosfetModel::pmos(0.4, 1e-3).with_demo_capacitances())
        }
        icstudio_pdk::PrimitiveDeviceKind::Resistor
        | icstudio_pdk::PrimitiveDeviceKind::Capacitor
        | icstudio_pdk::PrimitiveDeviceKind::Diode => None,
    }
}

/// Every stored schematic, keyed by name, as the netlister library.
pub fn schematic_library(root: &Path) -> Result<BTreeMap<String, Schematic>, SchematicError> {
    let mut library = BTreeMap::new();
    for name in SchematicStore::list(root)? {
        let schematic = SchematicStore::open(root, &name)?;
        library.insert(name, schematic);
    }
    Ok(library)
}

/// Result database directory of a project root.
pub fn results_root(project: &Path) -> PathBuf {
    project.join(".icstudio").join("results")
}

/// Run id and input hash for one simulation.
///
/// The hash is the first 8 lowercase hex digits of the FNV-1a-64 digest of the
/// run input text (canonical netlist, model package, and analysis parameters).
/// The run id is `<schematic>-<analysis>-<hash>` and the manifest's
/// `inputHash` is the same 8-digit text.
pub fn run_identity(schematic: &str, analysis: &str, run_input: &str) -> (String, String) {
    let digest = fnv1a64(run_input.as_bytes());
    let short = digest[..8].to_string();
    (format!("{schematic}-{analysis}-{short}"), short)
}

/// The deterministic manifest of one run: solver identity is fixed here.
pub fn build_run_manifest(
    run_id: impl Into<String>,
    project_id: impl Into<String>,
    project_revision: u64,
    analysis: impl Into<String>,
    input_hash: impl Into<String>,
) -> RunManifest {
    RunManifest {
        run_id: run_id.into(),
        project_id: project_id.into(),
        project_revision,
        analysis: analysis.into(),
        input_hash: input_hash.into(),
        solver: SOLVER.to_string(),
        solver_version: SOLVER_VERSION.to_string(),
    }
}

/// Loads a stored schematic into its bound native circuit and canonical
/// netlist text.
///
/// The structural package decides which device names exist; the model package
/// supplies the electrical cards. Unknown names are errors, never defaults.
///
/// `package`, when `Some`, is a *validation-only* primitive-device
/// package: flattening goes through
/// [`netlist_with_package`](icstudio_schematic::netlist_with_package)
/// so a primitive whose resolved model names a kind-compatible
/// device in it has its resolved parameters checked against that
/// device's definitions (a failure names the full instance path and
/// no circuit is produced). It does not select the binding package:
/// the named built-in `device_package_name` still supplies the
/// structural devices `bind_circuit` resolves, exactly as when
/// `package` is `None`. `None` is the historical behaviour,
/// byte-identical canonical netlist included.
fn load_bound(
    root: &Path,
    schematic_name: &str,
    device_package_name: &str,
    model_package_name: &str,
    package: Option<&DevicePackage>,
) -> Result<(Circuit, String), SimulationError> {
    let device_package = device_package(device_package_name).ok_or_else(|| {
        SimulationError::request(format!(
            "unknown device package '{device_package_name}'; expected 'sky130_style' or 'gf180_style'"
        ))
    })?;
    let model_package = device_model_package(model_package_name).ok_or_else(|| {
        SimulationError::request(format!(
            "unknown model package '{model_package_name}'; expected 'open_demo_level1' or 'open_demo_bsim4'"
        ))
    })?;
    let top = SchematicStore::open(root, schematic_name)?;
    let library = schematic_library(root)?;
    let flattened = netlist_with_package(&top, &library, package)?;
    let canonical = SpiceWriter::canonical_text(&flattened)?;
    let circuit = bind_circuit(&flattened, &device_package, &model_package)?;
    Ok((circuit, canonical))
}

/// Loads a stored schematic into the bound native circuit (no analysis).
///
/// This is the entry point for analyses that are not one of the shared
/// [`Analysis`] variants, such as RF S-parameter extraction.
pub fn load_circuit(
    root: &Path,
    schematic_name: &str,
    device_package_name: &str,
    model_package_name: &str,
) -> Result<Circuit, SimulationError> {
    load_circuit_with_device_package(
        root,
        schematic_name,
        device_package_name,
        model_package_name,
        None,
    )
}

/// [`load_circuit`] with an optional validation-only primitive-device
/// package (see `load_bound`): `Some(package)` rejects, by name, a
/// stored schematic whose resolved primitive parameters violate the
/// matching device's definitions, before any circuit is bound;
/// `None` is exactly [`load_circuit`].
pub fn load_circuit_with_device_package(
    root: &Path,
    schematic_name: &str,
    device_package_name: &str,
    model_package_name: &str,
    package: Option<&DevicePackage>,
) -> Result<Circuit, SimulationError> {
    load_bound(
        root,
        schematic_name,
        device_package_name,
        model_package_name,
        package,
    )
    .map(|(circuit, _)| circuit)
}

/// Runs one [`SimulationRequest`] against a project root with the default
/// [`AccuracyMode::Moderate`].
///
/// The run identity depends only on the stored schematic's canonical netlist,
/// the model package, the accuracy mode, and the analysis parameters, so
/// repeated calls and every surface agree. The manifest's project id and
/// revision come from the project snapshot; a non-persisted run tolerates a
/// project root with no snapshot so a bare schematic store stays simulatable,
/// while persistence requires one.
pub fn run_simulation(
    root: &Path,
    request: &SimulationRequest,
) -> Result<SimulationSummary, SimulationError> {
    run_simulation_with_accuracy(root, request, AccuracyMode::Moderate)
}

/// [`run_simulation`] with an optional validation-only
/// primitive-device package.
///
/// `Some(package)` enforces the package devices' parameter
/// definitions on the stored schematic's resolved primitive
/// parameters during loading (see `load_bound`): a violation is
/// rejected by name at this entry and no run exists. The package is
/// *not* folded into the run identity -- validation has no effect on
/// a passing run's outputs, so `None`, `Some(package)` with a passing
/// validation, and the legacy [`run_simulation`] all produce the
/// same run id and summary for the same request. `None` is exactly
/// [`run_simulation`]. The request's named device package still
/// selects the binding package; `package` only validates.
pub fn run_simulation_with_device_package(
    root: &Path,
    request: &SimulationRequest,
    package: Option<&DevicePackage>,
) -> Result<SimulationSummary, SimulationError> {
    run_simulation_with_accuracy_and_device_package(root, request, AccuracyMode::Moderate, package)
}

/// Runs one [`SimulationRequest`] against a project root under `accuracy`.
///
/// The mode changes the Newton tolerances, so it is part of the run identity:
/// two runs that differ only in accuracy get different run ids.
///
/// A non-converged operating-point analysis still returns a summary, with
/// `converged` false, the iterations spent, and a `warning`; the sweep
/// analyses propagate the solver error instead.
pub fn run_simulation_with_accuracy(
    root: &Path,
    request: &SimulationRequest,
    accuracy: AccuracyMode,
) -> Result<SimulationSummary, SimulationError> {
    run_simulation_with_accuracy_and_device_package(root, request, accuracy, None)
}

/// [`run_simulation_with_accuracy`] with an optional validation-only
/// primitive-device package (see [`run_simulation_with_device_package`]
/// for the semantics and the run-identity rule).
pub fn run_simulation_with_accuracy_and_device_package(
    root: &Path,
    request: &SimulationRequest,
    accuracy: AccuracyMode,
    package: Option<&DevicePackage>,
) -> Result<SimulationSummary, SimulationError> {
    validate_adaptive(request.adaptive, &request.analysis)?;
    validate_temperature(request.temperature_k)?;
    let (mut circuit, canonical) = load_bound(
        root,
        &request.schematic_name,
        &request.device_package,
        &request.model_package,
        package,
    )?;
    circuit.set_solver(request.solver);
    apply_temperature(&mut circuit, request.temperature_k);
    // Node and source defaults are filled in before hashing, so an omitted
    // default and its explicit value are the same run.
    let analysis = request.analysis.resolve(&circuit)?;
    run_bound(
        root,
        &circuit,
        &canonical,
        &request.schematic_name,
        &request.model_package,
        &analysis,
        accuracy,
        request.persist,
        request.solver,
        request.adaptive,
        request.temperature_k,
        // The stored-schematic request path carries no supply override;
        // corners thread one through the netlist entry points below.
        None,
        // ...and no Verilog-A registry (empty folds nothing).
        &BTreeMap::new(),
        // ...and no supplied diode cards: this path binds only the
        // named built-in model package, whose cards are fully
        // determined by the folded package-name line, so there are no
        // extracted cards to fold (empty folds nothing, byte-identical
        // legacy text). Extracted-card decks run through the netlist
        // entry with the diode map below.
        &BTreeMap::new(),
    )
}

/// Rejects a non-positive or non-finite simulation temperature: a malformed
/// request (`SimulationErrorKind::Request`), never a solver run. `None`
/// always passes (historical behaviour).
fn validate_temperature(temperature_k: Option<f64>) -> Result<(), SimulationError> {
    if let Some(temperature_k) = temperature_k
        && (!temperature_k.is_finite() || temperature_k <= 0.0)
    {
        return Err(SimulationError::request(format!(
            "temperature must be finite and positive (kelvin), got {temperature_k}"
        )));
    }
    Ok(())
}

/// Applies a validated request temperature to the bound circuit. The caller
/// validated it with [`validate_temperature`], so the setter cannot reject
/// it here.
fn apply_temperature(circuit: &mut Circuit, temperature_k: Option<f64>) {
    if temperature_k.is_some() {
        let _ = circuit.set_temperature_k(temperature_k);
    }
}

/// Rejects a non-finite supply-override voltage for the named source: a
/// malformed request (`SimulationErrorKind::Request`), never a solver run.
/// `None` always passes (no override is requested, and the carried volts
/// are then meaningless). Any finite value passes, including explicit
/// `0.0` and negative rails.
fn validate_supply(supply: Option<(&str, f64)>) -> Result<(), SimulationError> {
    if let Some((source, volts)) = supply
        && !volts.is_finite()
    {
        return Err(SimulationError::request(format!(
            "supply voltage for source '{source}' must be finite, got {volts}"
        )));
    }
    Ok(())
}

/// Applies a supply override to the bound circuit after binding (see
/// [`Circuit::set_named_source_dc`] for precedence and refusals). Absent is
/// a no-op: the bound circuit, and therefore the run, is the legacy one.
fn apply_supply(
    circuit: &mut Circuit,
    supply: Option<(&str, f64)>,
) -> Result<Option<(String, f64)>, SimulationError> {
    if let Some((source, volts)) = supply {
        let resolved = match resolve_independent_source_name(circuit, source) {
            Ok(name) => name,
            Err(err) if err.message().starts_with("ambiguous independent source") => {
                return Err(err);
            }
            Err(_) => source.to_string(),
        };
        circuit.set_named_source_dc(&resolved, volts)?;
        return Ok(Some((resolved, volts)));
    }
    Ok(None)
}

/// The Verilog-A module identity lines folded into the run identity: one
/// line per registry module, sorted by module name, rendering the module
/// from its `Debug` (AST) form.
///
/// Empty registry adds nothing (byte-identical legacy text). A parsed
/// [`VerilogAModule`] retains no source text, so this `Debug` rendering is
/// conservative and whitespace-sensitive (source positions are part of
/// the AST): it is an identity distinguisher only, explicitly not a
/// stable serialisation contract -- two sources that parse to the same
/// AST at different positions get different identities, never the
/// reverse (same identity must never hide different behaviour).
fn verilog_a_identity_text(registry: &BTreeMap<String, VerilogAModule>) -> String {
    if registry.is_empty() {
        return String::new();
    }
    let mut modules: Vec<(&String, &VerilogAModule)> = registry.iter().collect();
    modules.sort_by(|(left_key, left), (right_key, right)| {
        left.name
            .cmp(&right.name)
            .then_with(|| left_key.cmp(right_key))
    });
    let mut text = String::new();
    for (key, module) in modules {
        text.push_str(&format!("verilog-a: {key}={module:?}\n"));
    }
    text
}

/// The run-identity lines folded for diode model cards supplied alongside
/// a run: one line per card, sorted by model name (the map is a
/// [`BTreeMap`], so iteration order is canonical and insertion order
/// never matters), rendering the four legacy card fields with
/// [`canonical_number`] -- saturation current, emission coefficient,
/// thermal voltage, and the `XTI` exponent -- plus the
/// presence-keyed completeness suffix of [`diode_completeness_suffix`].
/// The thermal voltage is not settable from a `.model` card, but a
/// hand-built card can differ in it and it changes the bound circuit,
/// so it folds too.
///
/// Empty map adds nothing (byte-identical legacy text). A non-empty map
/// always adds its lines, even when a card equals the defaults: the map
/// is an explicit supply channel (extracted deck cards on the netlist
/// path), not a package-derived set -- the built-in packages' own
/// default `diode` card is never folded through here, so runs that bind
/// it without any supplied cards keep their historical run ids.
fn diode_identity_text(diode_models: &BTreeMap<String, DiodeModel>) -> String {
    if diode_models.is_empty() {
        return String::new();
    }
    let mut text = String::new();
    for (name, card) in diode_models {
        text.push_str(&format!(
            "diode: {name} is={} n={} vt={} xti={}{}\n",
            canonical_number(card.saturation_current),
            canonical_number(card.emission),
            canonical_number(card.thermal_voltage),
            canonical_number(card.xti),
            diode_completeness_suffix(card)
        ));
    }
    text
}

/// Presence-keyed completeness suffix for diode identity lines: one
/// ` <name>=<value>` per non-default (`!= 0.0`) completeness field, in
/// the fixed order `rs cjo m pb tt bv ibv`, rendered with
/// [`canonical_number`]. An all-defaults card renders `""`, so legacy
/// diode lines (and their run ids) are byte-identical; a card that
/// differs only in a completeness field folds a different suffix and
/// no longer collides with the default card's run.
fn diode_completeness_suffix(card: &DiodeModel) -> String {
    let mut suffix = String::new();
    for (name, value) in [
        ("rs", card.rs),
        ("cjo", card.cjo),
        ("m", card.m),
        ("pb", card.pb),
        ("tt", card.tt),
        ("bv", card.bv),
        ("ibv", card.ibv),
    ] {
        if value != 0.0 {
            suffix.push_str(&format!(" {name}={}", canonical_number(value)));
        }
    }
    suffix
}

/// Renders one optional card field for [`bound_model_identity_text`]:
/// [`canonical_number`] for a `Some` field and `-` for `None`, exactly
/// the per-field rendering of [`flicker_card_identity`].
fn bound_model_option(value: Option<f64>) -> String {
    value.map_or("-".to_string(), canonical_number)
}

/// The bound-model card lines folded into the run identity of the
/// netlist entry points (and only there): one line per card-carrying
/// element of the bound circuit, sorted by element name (then by the
/// rendered line, so element order never matters), rendering **all**
/// fields of the element's owned card copy with [`canonical_number`]
/// -- `Some` option fields via [`bound_model_option`], `None` as `-`:
///
/// ```text
/// boundModels <name>:level1 kind=<nmos|pmos> vto=<v> kp=<v> lambda=<v> gamma=<v> phi=<v> cox=<v> cgso=<v> cgdo=<v> cj=<v> pb=<v> junction_length=<v> kt1=<v> ute=<v> flicker_kf=<v> flicker_af=<v>\n
/// boundModels <name>:bsim4 vth0=<v> k1=<v> eta0=<v> nfactor=<v> u0=<v> vsat=<v> lambda=<v> width=<v> length=<v> toxe=<v> phi=<v> temperature_k=<v> kt1=<v> ute=<v> ua=<v> rds=<v> cgso=<v> cgdo=<v> cj=<v> pb=<v> junction_length=<v> flicker_kf=<v> flicker_af=<v>\n
/// boundModels <name>:diode is=<v> n=<v> vt=<v> xti=<v>[ rs=<v> cjo=<v> m=<v> pb=<v> tt=<v> bv=<v> ibv=<v>]\n
/// ```
///
/// (The diode completeness fields fold presence-keyed only — each
/// non-default field appends ` <name>=<v>` in the fixed order above —
/// so default diode lines stay byte-identical to the historical form.)
///
/// Presence-keyed like the temperature/supply/Verilog-A/diode folds:
/// a circuit with no foldable element (empty circuit, or only
/// resistors/capacitors/inductors/sources/Verilog-A instances) folds
/// `""`, preserving the legacy identity byte-identically. The
/// elements carry owned card copies from binding
/// ([`Element::Mosfet`] `model`, [`Element::Bsim4Mosfet`] `card`,
/// [`Element::Diode`] `model`), so the fold is derived from the bound
/// circuit itself -- no caller-supplied map is needed, which is how
/// diode cards fold on the plain netlist entries too (the same legacy
/// fields and completeness suffix `diode_identity_text` renders, keyed
/// by element name instead of model name). The `model-package:` line folds only the
/// package *name*, so without this block two same-name packages whose
/// cards differ (e.g. only in `KP`) collided on one run id -- and one
/// persisted `results_root/<run_id>` directory -- at different
/// operating points. The schematic path (`run_simulation*` via
/// [`SimulationRequest`]) does not fold this block: its packages are
/// named built-ins fully determined by the folded name line.
fn bound_model_identity_text(circuit: &Circuit) -> String {
    let mut lines: Vec<(&String, String)> = Vec::new();
    for element in circuit.elements() {
        match element {
            Element::Mosfet { name, model, .. } => {
                let kind = match model.kind {
                    MosfetKind::Nmos => "nmos",
                    MosfetKind::Pmos => "pmos",
                };
                lines.push((
                    name,
                    format!(
                        "boundModels {name}:level1 kind={kind} vto={} kp={} lambda={} \
                         gamma={} phi={} cox={} cgso={} cgdo={} cj={} pb={} \
                         junction_length={} kt1={} ute={} flicker_kf={} flicker_af={}\n",
                        canonical_number(model.vto),
                        canonical_number(model.kp),
                        canonical_number(model.lambda),
                        canonical_number(model.gamma),
                        canonical_number(model.phi),
                        canonical_number(model.cox),
                        canonical_number(model.cgso),
                        canonical_number(model.cgdo),
                        canonical_number(model.cj),
                        canonical_number(model.pb),
                        canonical_number(model.junction_length),
                        canonical_number(model.kt1),
                        canonical_number(model.ute),
                        bound_model_option(model.flicker_kf),
                        bound_model_option(model.flicker_af),
                    ),
                ));
            }
            Element::Bsim4Mosfet { name, card, .. } => {
                // `kind=pmos` appended only for PMOS cards: NMOS lines
                // stay byte-identical to the pre-kind fold (identities
                // preserved), while same-numerics NMOS/PMOS no longer
                // collide.
                let kind_suffix = if card.kind == MosfetKind::Pmos {
                    " kind=pmos"
                } else {
                    ""
                };
                lines.push((
                    name,
                    format!(
                        "boundModels {name}:bsim4 vth0={} k1={} eta0={} nfactor={} u0={} \
                         vsat={} lambda={} width={} length={} toxe={} phi={} \
                         temperature_k={} kt1={} ute={} ua={} rds={} cgso={} cgdo={} \
                         cj={} pb={} junction_length={} flicker_kf={} flicker_af={}{}\n",
                        canonical_number(card.vth0),
                        canonical_number(card.k1),
                        canonical_number(card.eta0),
                        canonical_number(card.nfactor),
                        canonical_number(card.u0),
                        canonical_number(card.vsat),
                        canonical_number(card.lambda),
                        canonical_number(card.width),
                        canonical_number(card.length),
                        canonical_number(card.toxe),
                        canonical_number(card.phi),
                        canonical_number(card.temperature_k),
                        canonical_number(card.kt1),
                        canonical_number(card.ute),
                        canonical_number(card.ua),
                        canonical_number(card.rds),
                        canonical_number(card.cgso),
                        canonical_number(card.cgdo),
                        canonical_number(card.cj),
                        canonical_number(card.pb),
                        canonical_number(card.junction_length),
                        bound_model_option(card.flicker_kf),
                        bound_model_option(card.flicker_af),
                        kind_suffix,
                    ),
                ));
            }
            Element::Diode { name, model, .. } => {
                lines.push((
                    name,
                    format!(
                        "boundModels {name}:diode is={} n={} vt={} xti={}{}\n",
                        canonical_number(model.saturation_current),
                        canonical_number(model.emission),
                        canonical_number(model.thermal_voltage),
                        canonical_number(model.xti),
                        diode_completeness_suffix(model)
                    ),
                ));
            }
            _ => {}
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    lines.sort_by(|left, right| left.0.cmp(right.0).then_with(|| left.1.cmp(&right.1)));
    let mut text = String::new();
    for (_, line) in lines {
        text.push_str(&line);
    }
    text
}

/// The run-identity input text: canonical netlist, model package, accuracy,
/// solver, the adaptive flag, an optional temperature line, an optional
/// supply line, an optional Verilog-A registry block, an optional diode
/// card block, and the analysis parameters (see [`Analysis::identity_text`]).
///
/// With no temperature requested the text is byte-identical to the format
/// used before temperature corners existed, so historical run ids are
/// preserved. A requested temperature always adds its line, even at the
/// nominal 300.15 K, because `Some(300.15)` is not the same request as
/// absent: it also pins BSIM4 cards that carry a non-nominal card
/// temperature to 300.15 K for the run. A supply override folds in the
/// same `Some`-only way: absent adds nothing (byte-identical legacy text,
/// even if a volts value is carried alongside), while a present override
/// always adds its line -- an explicit `0.0` is a real 0 V rail and must
/// not collide with the absent-override run. A Verilog-A registry folds
/// in the same way (see [`verilog_a_identity_text`]): empty adds nothing,
/// non-empty always adds its lines, so a run bound against a companion
/// module never collides with the registry-free run. Diode cards fold
/// presence-keyed in exactly the same way (see [`diode_identity_text`]):
/// the canonical netlist text excludes `.model` lines (the structural
/// parser extracts them away) and the model-package line folds only the
/// package *name*, so without this block two decks differing only in a
/// diode card -- or a caller-supplied map differing in any field --
/// would collide on one run id with different voltages.
#[allow(clippy::too_many_arguments)]
fn run_input_text(
    canonical: &str,
    model_package_name: &str,
    accuracy: AccuracyMode,
    solver: SolverKind,
    adaptive: bool,
    temperature_k: Option<f64>,
    supply: Option<(&str, f64)>,
    verilog_a_registry: &BTreeMap<String, VerilogAModule>,
    diode_models: &BTreeMap<String, DiodeModel>,
    analysis: &Analysis,
) -> String {
    let temperature = match temperature_k {
        Some(temperature_k) => format!("temperature: {}\n", canonical_number(temperature_k)),
        None => String::new(),
    };
    let supply = match supply {
        Some((source, volts)) => format!("supply: {source}={}\n", canonical_number(volts)),
        None => String::new(),
    };
    let verilog_a = verilog_a_identity_text(verilog_a_registry);
    let diode = diode_identity_text(diode_models);
    format!(
        "{canonical}model-package: {model_package_name}\naccuracy: {}\nsolver: {}\nadaptive: {}\n{temperature}{supply}{verilog_a}{diode}{}",
        accuracy.name(),
        solver.name(),
        adaptive,
        analysis.identity_text()
    )
}

/// Rejects adaptive step control for every analysis but transient: a
/// malformed request (`SimulationErrorKind::Request`), never a solver run.
fn validate_adaptive(adaptive: bool, analysis: &Analysis) -> Result<(), SimulationError> {
    if adaptive && !matches!(analysis, Analysis::Tran { .. }) {
        return Err(SimulationError::request(
            "adaptive is only supported for tran analysis",
        ));
    }
    Ok(())
}

/// Runs an analysis on an already-parsed structural netlist, for example the
/// PEX back-annotated netlist, reusing the manifest, run identity and summary
/// of [`run_simulation`].
///
/// The netlist's top circuit must contain only primitive instances (flatten
/// a hierarchical netlist first), exactly like
/// [`from_netlist_with_model_package`](crate::from_netlist_with_model_package).
#[allow(clippy::too_many_arguments)]
pub fn run_netlist_simulation(
    root: &Path,
    netlist: &Netlist,
    schematic_name: &str,
    models: &DeviceModelPackage,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
) -> Result<SimulationSummary, SimulationError> {
    run_netlist_simulation_with_solver(
        root,
        netlist,
        schematic_name,
        models,
        analysis,
        accuracy,
        persist,
        SolverKind::Dense,
        false,
    )
}

/// [`run_netlist_simulation`] with an optional validation-only
/// primitive-device package.
///
/// `Some(package)` validates the netlist top circuit's instance
/// parameters against the matching package devices before binding
/// (see `validate_netlist_against_device_package`): a violation is
/// rejected by name at this entry and no run exists. The package is
/// not folded into the run identity, so a passing run -- and `None`,
/// which is exactly [`run_netlist_simulation`] -- keeps the legacy
/// run id and summary. The `models` package still supplies the
/// binding cards; `package` only validates.
#[allow(clippy::too_many_arguments)]
pub fn run_netlist_simulation_with_device_package(
    root: &Path,
    netlist: &Netlist,
    schematic_name: &str,
    models: &DeviceModelPackage,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
    package: Option<&DevicePackage>,
) -> Result<SimulationSummary, SimulationError> {
    run_netlist_simulation_with_supply_verilog_a_and_device_package(
        root,
        netlist,
        schematic_name,
        models,
        analysis,
        accuracy,
        persist,
        SolverKind::Dense,
        false,
        None,
        None,
        0.0,
        &BTreeMap::new(),
        package,
    )
}

/// Validates a flattened netlist's top-circuit instance parameters
/// against `package`, when one is supplied.
///
/// An instance is checked only when its model or value names a
/// *kind-compatible* device in the package (via
/// [`schematic_kind_for_primitive_device`]); each of its parameters
/// that has a definition on that device must satisfy the definition,
/// with the same `check_value` clauses and error voice as the
/// schematic validator (`instance '<i>' parameter '<n>': expected
/// <clause>, found '<v>'`, wrapped with the instance and device
/// names exactly as the netlister's primitive arm wraps it).
/// Parameters without a definition, def-less devices, lookup misses
/// (value tokens, sources, unknown devices), and kind-incompatible
/// hits pass through untouched; a missing top circuit is left for
/// the binder to report. `None` (the legacy path) checks nothing.
fn validate_netlist_against_device_package(
    netlist: &Netlist,
    package: Option<&DevicePackage>,
) -> Result<(), SimulationError> {
    let Some(package) = package else {
        return Ok(());
    };
    let Some(top) = netlist.circuits().get(netlist.top()) else {
        return Ok(());
    };
    for instance in top.instances().values() {
        let Some(device) = package.device(&instance.model_or_value) else {
            continue;
        };
        if schematic_kind_for_primitive_device(device.kind) != Some(instance.kind)
            || device.parameter_defs.is_empty()
        {
            continue;
        }
        for (name, value) in &instance.parameters {
            let Some(def) = device
                .parameter_defs
                .iter()
                .find(|definition| &definition.name == name)
            else {
                continue;
            };
            if let Err(expected) = def.check_value(value) {
                // As in the schematic validator, an unparseable
                // persisted bound keeps its full-definition form.
                if expected.starts_with("parameter definition '") {
                    return Err(SimulationError::runtime(format!(
                        "invalid parameters at primitive instance '{}' of '{}': {}",
                        instance.name, device.name, expected
                    )));
                }
                return Err(SimulationError::runtime(format!(
                    "invalid parameters at primitive instance '{}' of '{}': \
                     instance '{}' parameter '{name}': expected {expected}, found '{value}'",
                    instance.name, device.name, instance.name
                )));
            }
        }
    }
    Ok(())
}

/// [`run_netlist_simulation`] under an explicit linear `solver` and, for a
/// transient analysis, optional adaptive LTE step control.
///
/// The solver and adaptive flag are part of the run identity exactly as in
/// [`run_simulation_with_accuracy`], so a netlist run and a stored-schematic
/// run of the same circuit and configuration share one run id. No
/// temperature corner is requested (the historical behaviour); use
/// [`run_netlist_simulation_with_temperature`] for one.
#[allow(clippy::too_many_arguments)]
pub fn run_netlist_simulation_with_solver(
    root: &Path,
    netlist: &Netlist,
    schematic_name: &str,
    models: &DeviceModelPackage,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
    solver: SolverKind,
    adaptive: bool,
) -> Result<SimulationSummary, SimulationError> {
    run_netlist_simulation_with_temperature(
        root,
        netlist,
        schematic_name,
        models,
        analysis,
        accuracy,
        persist,
        solver,
        adaptive,
        None,
    )
}

/// [`run_netlist_simulation_with_solver`] under an optional simulation
/// temperature (`temperature_k`, kelvin), with no supply override.
///
/// `None` is the historical behaviour and run identity; `Some(t)` runs the
/// temperature corner described on [`SimulationRequest::temperature_k`]
/// and folds the temperature into the run identity. A non-positive or
/// non-finite temperature is a malformed request
/// ([`SimulationErrorKind::Request`]). For a supply-override corner use
/// [`run_netlist_simulation_with_supply`].
#[allow(clippy::too_many_arguments)]
pub fn run_netlist_simulation_with_temperature(
    root: &Path,
    netlist: &Netlist,
    schematic_name: &str,
    models: &DeviceModelPackage,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
    solver: SolverKind,
    adaptive: bool,
    temperature_k: Option<f64>,
) -> Result<SimulationSummary, SimulationError> {
    run_netlist_simulation_with_supply(
        root,
        netlist,
        schematic_name,
        models,
        analysis,
        accuracy,
        persist,
        solver,
        adaptive,
        temperature_k,
        None,
        0.0,
    )
}

/// [`run_netlist_simulation_with_temperature`] under an optional explicit
/// named-supply-source DC override.
///
/// `supply_source` names the one voltage source whose DC value the corner
/// overrides, and `supply_volts` is that value in volts; it is meaningful
/// only when `supply_source` is `Some`. The absent pair (`None`, any
/// carried volts) is the historical behaviour: same bound circuit, same
/// run identity byte for byte. A present pair applies
/// [`Circuit::set_named_source_dc`] after binding, so it wins over the
/// netlist DC (including parameter-substituted values), and it folds into
/// the run identity -- an explicit `0.0` is a real 0 V rail and gets its
/// own identity. Refusals are named errors and never a solver run: a
/// non-finite volts value is a malformed request
/// ([`SimulationErrorKind::Request`]) rejected before binding, while an
/// unknown source name, a name belonging to a non-voltage-source element,
/// or a source carrying a waveform (pulse/sine/PWL) fails after binding
/// with the source named. The source's AC phasor is untouched.
#[allow(clippy::too_many_arguments)]
pub fn run_netlist_simulation_with_supply(
    root: &Path,
    netlist: &Netlist,
    schematic_name: &str,
    models: &DeviceModelPackage,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
    solver: SolverKind,
    adaptive: bool,
    temperature_k: Option<f64>,
    supply_source: Option<&str>,
    supply_volts: f64,
) -> Result<SimulationSummary, SimulationError> {
    run_netlist_simulation_with_supply_and_verilog_a(
        root,
        netlist,
        schematic_name,
        models,
        analysis,
        accuracy,
        persist,
        solver,
        adaptive,
        temperature_k,
        supply_source,
        supply_volts,
        &BTreeMap::new(),
    )
}

/// [`run_netlist_simulation_with_supply`] additionally binding
/// companion-file Verilog-A modules from `registry`.
///
/// Exactly the supply wrapper's signature plus the registry: every other
/// knob (temperature, supply override, solver, adaptive) behaves and
/// folds into the run identity as there, and the netlist is bound with
/// [`crate::from_netlist_with_verilog_a`] instead of
/// [`crate::from_netlist_with_model_package`], so an `X`-spelling
/// instance whose last token names a registry module becomes a
/// Verilog-A element (see that function's precedence and bounds; an
/// absent name keeps the flatten-first error). A non-empty registry
/// folds its module identity into the run identity (see
/// `run_input_text`); an empty registry is byte-identical to
/// [`run_netlist_simulation_with_supply`], which delegates here.
#[allow(clippy::too_many_arguments)]
pub fn run_netlist_simulation_with_supply_and_verilog_a(
    root: &Path,
    netlist: &Netlist,
    schematic_name: &str,
    models: &DeviceModelPackage,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
    solver: SolverKind,
    adaptive: bool,
    temperature_k: Option<f64>,
    supply_source: Option<&str>,
    supply_volts: f64,
    registry: &BTreeMap<String, VerilogAModule>,
) -> Result<SimulationSummary, SimulationError> {
    run_netlist_simulation_with_supply_verilog_a_and_device_package(
        root,
        netlist,
        schematic_name,
        models,
        analysis,
        accuracy,
        persist,
        solver,
        adaptive,
        temperature_k,
        supply_source,
        supply_volts,
        registry,
        None,
    )
}

/// [`run_netlist_simulation_with_supply_and_verilog_a`] with an
/// optional validation-only primitive-device package.
///
/// Exactly the Verilog-A wrapper's signature plus `package`: every
/// other knob behaves and folds into the run identity as there, and
/// `package` changes nothing that reaches the run identity either --
/// when `Some`, the netlist top circuit's instance parameters are
/// first validated against the matching kind-compatible package
/// devices (see `validate_netlist_against_device_package`), and a
/// violation is rejected by name before binding (no run exists);
/// when `None` this is exactly
/// [`run_netlist_simulation_with_supply_and_verilog_a`], which
/// delegates here. This entry supplies no caller diode map: it
/// delegates with an empty diode map to
/// [`run_netlist_simulation_with_supply_verilog_a_and_device_package_and_diode_models`];
/// the bound diode (and MOSFET) cards still fold there through the
/// derivation from the bound circuit, and callers running decks with
/// extracted `.model` diode cards additionally pass the map at that
/// entry.
#[allow(clippy::too_many_arguments)]
pub fn run_netlist_simulation_with_supply_verilog_a_and_device_package(
    root: &Path,
    netlist: &Netlist,
    schematic_name: &str,
    models: &DeviceModelPackage,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
    solver: SolverKind,
    adaptive: bool,
    temperature_k: Option<f64>,
    supply_source: Option<&str>,
    supply_volts: f64,
    registry: &BTreeMap<String, VerilogAModule>,
    package: Option<&DevicePackage>,
) -> Result<SimulationSummary, SimulationError> {
    run_netlist_simulation_with_supply_verilog_a_and_device_package_and_diode_models(
        root,
        netlist,
        schematic_name,
        models,
        analysis,
        accuracy,
        persist,
        solver,
        adaptive,
        temperature_k,
        supply_source,
        supply_volts,
        registry,
        package,
        &BTreeMap::new(),
    )
}

/// [`run_netlist_simulation_with_supply_verilog_a_and_device_package`]
/// additionally folding caller-supplied diode model cards into the run
/// identity.
///
/// Exactly the unified wrapper's signature plus `diode_models`: every
/// knob (temperature, supply override, solver, adaptive, Verilog-A
/// registry, validation-only device package) behaves as there, and the
/// netlist is bound from `models` exactly as there. The supplied map
/// folds into the run identity presence-keyed (see `run_input_text`/
/// `diode_identity_text`): an empty map adds no diode-map lines;
/// non-empty adds one canonical line per card (all four fields,
/// sorted by name), independent of the analysis, so decks differing
/// only in a diode card (for example only in `IS=`) never collide on
/// one run id while producing different voltages.
///
/// Independently of the map, every netlist entry (this terminal entry
/// and all wrappers delegating here, including the plain
/// [`run_netlist_simulation`]) folds the bound circuit's card content
/// derived from the bound elements themselves (see
/// `bound_model_identity_text`): Level-1, BSIM4-subset and diode
/// cards all fold every field, sorted by element name, presence-
/// keyed (`""` -- byte-identical legacy identity -- when the bound
/// circuit carries no foldable element). Two same-name packages
/// whose cards differ therefore get different run ids on the plain
/// entries with no caller-supplied map, and diode cards fold through
/// this same derivation there; on this entry the caller map folds
/// additionally, exactly as before.
///
/// Contract: `diode_models` is an identity-supply channel, not a second
/// binding channel. It must mirror the diode cards the caller has
/// folded into `models` (the CLI/MCP extraction flow augments its
/// package clone with the extracted cards -- refusing any name
/// collision with an existing package model -- and passes the same map
/// here); binding itself always reads `models`, so this entry never
/// merges, overwrites, or re-checks collisions. The one collision
/// semantics end-to-end is therefore the augmentation refusal at the
/// extraction callers. This entry lives in `icstudio_spice::simulate`
/// (the crate's public `simulate` module) rather than the crate-root
/// re-export list, so existing callers of the unified wrapper keep
/// their signatures.
#[allow(clippy::too_many_arguments)]
pub fn run_netlist_simulation_with_supply_verilog_a_and_device_package_and_diode_models(
    root: &Path,
    netlist: &Netlist,
    schematic_name: &str,
    models: &DeviceModelPackage,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
    solver: SolverKind,
    adaptive: bool,
    temperature_k: Option<f64>,
    supply_source: Option<&str>,
    supply_volts: f64,
    registry: &BTreeMap<String, VerilogAModule>,
    package: Option<&DevicePackage>,
    diode_models: &BTreeMap<String, DiodeModel>,
) -> Result<SimulationSummary, SimulationError> {
    validate_adaptive(adaptive, analysis)?;
    validate_temperature(temperature_k)?;
    let supply = supply_source.map(|source| (source, supply_volts));
    validate_supply(supply)?;
    validate_netlist_against_device_package(netlist, package)?;
    let canonical = SpiceWriter::canonical_text(netlist)?;
    let mut circuit = crate::netlist::from_netlist_with_verilog_a(netlist, models, registry)?;
    circuit.set_solver(solver);
    apply_temperature(&mut circuit, temperature_k);
    let supply = apply_supply(&mut circuit, supply)?;
    let supply = supply
        .as_ref()
        .map(|(source, volts)| (source.as_str(), *volts));
    let analysis = analysis.resolve(&circuit)?;
    // Bound-model content fold (netlist entries only): derived from
    // the bound circuit's owned card copies, appended after the
    // flicker fold inside `run_bound_with_extra_identity`. `""` when
    // the bound circuit carries no foldable element, preserving the
    // legacy identity byte-identically in that case.
    let bound_models = bound_model_identity_text(&circuit);
    run_bound_with_extra_identity(
        root,
        &circuit,
        &canonical,
        schematic_name,
        &models.name,
        &analysis,
        accuracy,
        persist,
        solver,
        adaptive,
        temperature_k,
        supply,
        registry,
        diode_models,
        &bound_models,
    )
}

/// Shared tail of [`run_simulation_with_accuracy`] and
/// [`run_netlist_simulation`]: identity, manifest, analysis and persistence.
///
/// The schematic path reaches this wrapper with no extra identity
/// text, so its run ids are byte-identical to the historical form;
/// only the netlist entries pass a derived block (see
/// [`run_bound_with_extra_identity`]).
#[allow(clippy::too_many_arguments)]
fn run_bound(
    root: &Path,
    circuit: &Circuit,
    canonical: &str,
    schematic_name: &str,
    model_package_name: &str,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
    solver: SolverKind,
    adaptive: bool,
    temperature_k: Option<f64>,
    supply: Option<(&str, f64)>,
    verilog_a_registry: &BTreeMap<String, VerilogAModule>,
    diode_models: &BTreeMap<String, DiodeModel>,
) -> Result<SimulationSummary, SimulationError> {
    run_bound_with_extra_identity(
        root,
        circuit,
        canonical,
        schematic_name,
        model_package_name,
        analysis,
        accuracy,
        persist,
        solver,
        adaptive,
        temperature_k,
        supply,
        verilog_a_registry,
        diode_models,
        "",
    )
}

/// [`run_bound`] with an extra identity block appended after the
/// flicker-card fold: `""` is byte-identical to [`run_bound`]. Only
/// the netlist terminal entry passes a non-empty block -- the
/// bound-model card fold derived from the bound circuit (see
/// [`bound_model_identity_text`]) -- so netlist runs whose packages
/// are same-name but content-different cannot collide, while the
/// schematic path is unchanged.
#[allow(clippy::too_many_arguments)]
fn run_bound_with_extra_identity(
    root: &Path,
    circuit: &Circuit,
    canonical: &str,
    schematic_name: &str,
    model_package_name: &str,
    analysis: &Analysis,
    accuracy: AccuracyMode,
    persist: bool,
    solver: SolverKind,
    adaptive: bool,
    temperature_k: Option<f64>,
    supply: Option<(&str, f64)>,
    verilog_a_registry: &BTreeMap<String, VerilogAModule>,
    diode_models: &BTreeMap<String, DiodeModel>,
    extra_identity: &str,
) -> Result<SimulationSummary, SimulationError> {
    validate_adaptive(adaptive, analysis)?;
    validate_temperature(temperature_k)?;
    validate_supply(supply)?;
    // The model package and accuracy mode change the electrical result and
    // the analysis parameters change the sampled data, so all are part of the
    // identity. The solver kind and the adaptive flag change the numerical
    // path (and therefore the sampled data), so they are folded in too:
    // different configurations never collide, identical ones keep one id.
    // A requested temperature changes the electrical result for the models
    // that consume it and is folded in the same way, but only when present:
    // absent adds nothing, preserving historical run ids byte-identically
    // (see `run_input_text`). A supply override changes the result by
    // construction and folds in the same `Some`-only way, as does a
    // non-empty Verilog-A registry, and as do supplied diode cards (the
    // canonical text excludes `.model` lines and the package line folds
    // only the package name, so extracted cards need their own fold).
    let mut run_input = run_input_text(
        canonical,
        model_package_name,
        accuracy,
        solver,
        adaptive,
        temperature_k,
        supply,
        verilog_a_registry,
        diode_models,
        analysis,
    );
    // Per-device flicker card overrides fold only for Noise/Pnoise
    // runs (see `flicker_card_identity`): appended after the
    // existing identity text, `""` byte-identical when no device
    // carries an override (and for every other analysis).
    run_input.push_str(&flicker_card_identity(circuit, analysis));
    // Entry-specific extra identity, appended last: `""` on the
    // schematic path (byte-identical legacy ids); on the netlist
    // path the bound-model card fold derived from the bound circuit
    // (see `bound_model_identity_text`), itself `""` when the bound
    // circuit carries no foldable element.
    run_input.push_str(extra_identity);
    let (run_id, input_hash) = run_identity(schematic_name, analysis.name(), &run_input);
    let (project_id, project_revision) = project_identity(root, persist)?;
    let manifest = build_run_manifest(
        run_id.clone(),
        project_id,
        project_revision,
        analysis.name(),
        input_hash,
    );

    let mut summary = SimulationSummary {
        analysis: analysis.name().to_string(),
        run_id,
        persisted_run: None,
        accuracy,
        solver,
        adaptive: None,
        pss: None,
        hb: None,
        pac: None,
        pxf: None,
        pnoise: None,
        iterations: 0,
        converged: true,
        warning: None,
        node_voltages: Vec::new(),
        devices: Vec::new(),
        dc: None,
        sweep: None,
        noise: None,
    };
    let mut stored: Option<ResultSet> = None;
    match &analysis {
        Analysis::Op => {
            let point = match circuit.operating_point_with_accuracy(accuracy) {
                Ok(point) => point,
                Err(failure) => {
                    summary.converged = false;
                    summary.iterations = failure.iterations;
                    summary.warning = Some(failure.error.to_string());
                    return Ok(summary);
                }
            };
            summary.iterations = point.iterations;
            let solution = point.solution;
            let mut voltages = Vec::with_capacity(circuit.node_names().len());
            for node in circuit.node_names() {
                let voltage = solution.voltage(node)?;
                if !voltage.is_finite() {
                    return Err(SimulationError::runtime(format!(
                        "simulation produced a non-finite value {voltage}"
                    )));
                }
                voltages.push((node.clone(), voltage));
            }
            summary.node_voltages = voltages.iter().take(MAX_SUMMARY_NODES).cloned().collect();
            summary.devices = circuit.mosfet_bias(&solution);
            if persist {
                // One sample per node; the operating point has no sweep axis.
                let signals: Vec<Signal> = voltages
                    .iter()
                    .skip(1)
                    .map(|(node, voltage)| Signal {
                        name: node.clone(),
                        unit: "V".to_string(),
                        axis: vec![0.0],
                        values: vec![*voltage],
                    })
                    .collect();
                stored = Some(ResultSet::new(manifest.clone(), signals)?);
            }
        }
        Analysis::Dc {
            source,
            start,
            stop,
            step,
        } => {
            let node = swept_node(circuit, source).ok_or_else(|| {
                SimulationError::runtime(format!("unknown independent source '{source}'"))
            })?;
            let (sweeps, iterations) =
                circuit.dc_sweep_with_accuracy(source, *start, *stop, *step, accuracy)?;
            summary.iterations = iterations;
            let mut values = Vec::with_capacity(sweeps.len());
            for (_, solution) in &sweeps {
                values.push(solution.voltage(&node)?);
            }
            for value in &values {
                if !value.is_finite() {
                    return Err(SimulationError::runtime(format!(
                        "simulation produced a non-finite value {value}"
                    )));
                }
            }
            let minimum = values.iter().copied().fold(f64::INFINITY, f64::min);
            let maximum = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            let final_value = *values.last().expect("a DC sweep has at least one point");
            // Every non-ground node over the swept axis, computed once and
            // shared by the summary and the persisted result set.
            let axis: Vec<f64> = sweeps.iter().map(|(value, _)| *value).collect();
            let per_node: Vec<(String, Vec<f64>)> = circuit
                .node_names()
                .iter()
                .skip(1)
                .map(|name| {
                    let values = sweeps
                        .iter()
                        .map(|(_, solution)| solution.voltage(name).unwrap_or(0.0))
                        .collect();
                    (name.clone(), values)
                })
                .collect();
            let candidates: Vec<&(String, Vec<f64>)> =
                per_node.iter().filter(|(name, _)| name != &node).collect();
            // Complete or absent: a truncated list would make `--output-node`
            // report a real node as unknown, so the caller's re-sweep
            // fallback must be reachable instead.
            let outputs = if candidates.len() <= MAX_SUMMARY_SIGNALS {
                candidates
                    .into_iter()
                    .map(|(name, values)| signal_summary(name, "V", &axis, values))
                    .collect()
            } else {
                Vec::new()
            };
            summary.dc = Some(DcSummary {
                points: sweeps.len(),
                source: source.clone(),
                swept_node: node,
                minimum,
                maximum,
                final_value,
                outputs,
            });
            if persist {
                // Every non-ground node becomes a signal over the swept axis.
                let signals: Vec<Signal> = per_node
                    .into_iter()
                    .map(|(name, values)| Signal {
                        name,
                        unit: "V".to_string(),
                        axis: axis.clone(),
                        values,
                    })
                    .collect();
                stored = Some(ResultSet::new(manifest.clone(), signals)?);
            }
        }
        Analysis::Tran {
            time_step,
            stop_time,
        } => {
            // Adaptive exhaustion (max_steps spent, or a step that cannot
            // meet its LTE tolerance at min_step) surfaces from
            // `transient_adaptive` as a `SimError`, which converts to a
            // runtime `SimulationError` (`-32001` on the MCP surface) exactly
            // like a fixed-step solver failure.
            let waveforms = if adaptive {
                let options = adaptive_options_for_accuracy(accuracy, *time_step, *stop_time);
                let solution = circuit.transient_adaptive(*time_step, *stop_time, options)?;
                summary.iterations = solution.iterations;
                summary.adaptive = Some(AdaptiveSummary {
                    accepted: solution.accepted,
                    rejected: solution.rejected,
                    min_step: solution.min_step_used,
                    max_step: solution.max_step_used,
                });
                TransientSolution {
                    times: solution.times,
                    traces: solution.traces,
                }
            } else {
                let (waveforms, iterations) =
                    circuit.transient_with_iterations(*time_step, *stop_time)?;
                summary.iterations = iterations;
                waveforms
            };
            summary.sweep = Some(transient_summary(&waveforms));
            if persist {
                stored = Some(waveforms.result_set(manifest.clone())?);
            }
        }
        Analysis::Pss { period, time_step } => {
            // Driven shooting PSS with the library defaults for the budgets
            // and warmup; the run's accuracy mode threads into every inner
            // solve. The solution converts to a transient-shaped waveform
            // set over its phase-relative period axis, so the summary and
            // the persisted result set (manifest analysis `pss`, via
            // `analysis.name()`) share the tran path.
            let options = PssOptions {
                period: *period,
                time_step: *time_step,
                ..PssOptions::default()
            };
            let solution = circuit.periodic_steady_state(&options, accuracy)?;
            summary.iterations = solution.newton_iterations;
            summary.pss = Some(PssSummary {
                period: solution.period,
                shooting_iterations: solution.shooting_iterations,
                period_evaluations: solution.period_evaluations,
                residual_ratio: solution.residual_ratio,
            });
            let waveforms = TransientSolution {
                times: solution.times,
                traces: solution.traces,
            };
            summary.sweep = Some(transient_summary(&waveforms));
            if persist {
                stored = Some(waveforms.result_set(manifest.clone())?);
            }
        }
        Analysis::PssAutonomous {
            initial_period,
            steps_per_period,
        } => {
            // Autonomous shooting PSS with the library defaults for the
            // budgets and warmup; the run's accuracy mode threads into
            // every inner solve (and the seed operating point), exactly as
            // driven PSS. The summary reuses the PSS block with the
            // *solved* period, and the solution converts to a
            // transient-shaped waveform set over its phase-relative solved
            // period axis, so the persisted manifest analysis is
            // `pss-auto` (via `analysis.name()`).
            let options = AutonomousPssOptions {
                initial_period: *initial_period,
                steps_per_period: *steps_per_period as usize,
                ..AutonomousPssOptions::default()
            };
            let solution = circuit.periodic_steady_state_autonomous(&options, accuracy)?;
            summary.iterations = solution.newton_iterations;
            summary.pss = Some(PssSummary {
                period: solution.period,
                shooting_iterations: solution.shooting_iterations,
                period_evaluations: solution.period_evaluations,
                residual_ratio: solution.residual_ratio,
            });
            let waveforms = TransientSolution {
                times: solution.times,
                traces: solution.traces,
            };
            summary.sweep = Some(transient_summary(&waveforms));
            if persist {
                stored = Some(waveforms.result_set(manifest.clone())?);
            }
        }
        Analysis::Hb { period, harmonics } => {
            // Harmonic balance with the library defaults for the budgets;
            // the run's accuracy mode threads into the core solve. The
            // request temperature was already applied to the bound
            // circuit before dispatch (see the callers of `run_bound`),
            // and the HB core honors the circuit's effective temperature,
            // so there is nothing HB-specific to thread here. The
            // solution converts to a transient-shaped waveform set over
            // its period axis -- `HbSolution` carries node traces only
            // (no branch traces), exactly like the PSS conversion above --
            // so the summary and the persisted result set (manifest
            // analysis `hb`, via `analysis.name()`) share the tran path.
            // HB measure experiments are deferred: no experiment wiring
            // reaches this arm in this slice.
            let options = HbOptions {
                period: *period,
                harmonics: *harmonics,
                ..HbOptions::default()
            };
            let solution = circuit.harmonic_balance(&options, accuracy)?;
            summary.iterations = solution.newton_iterations;
            summary.hb = Some(HbSummary {
                period: solution.period,
                harmonics: solution.harmonics,
                samples_per_period: solution.samples_per_period,
                newton_iterations: solution.newton_iterations,
                residual_ratio: solution.residual_ratio,
                tail_ratio: solution.tail_ratio,
            });
            let waveforms = TransientSolution {
                times: solution.times,
                traces: solution.traces,
            };
            summary.sweep = Some(transient_summary(&waveforms));
            if persist {
                stored = Some(waveforms.result_set(manifest.clone())?);
            }
        }
        Analysis::Pac {
            period,
            harmonics,
            input_source,
            start_frequency,
            stop_frequency,
            points,
            trajectory_steps,
            autonomous,
        } => {
            // Periodic AC about the selected trajectory at these
            // options (library trajectory budgets; the run's
            // accuracy mode threads into the core solve):
            // `trajectory_steps == 0` is the HB trajectory, any
            // positive count is the PSS shooting trajectory (see
            // `pac_trajectory_for`, with `autonomous` selecting
            // the autonomous-PSS trajectory at the guess period;
            // no step pre-check — the core floor owns it). The
            // input source is
            // resolved here with the `resolve` pattern as well as
            // in `Analysis::resolve`: entry points resolve before
            // dispatch, so this is idempotent there, and a direct
            // `run_bound` caller naming no source (or an unknown
            // one) still gets the documented default (the first
            // independent source) or the named unknown-source
            // rejection. The input frequencies are the AC sweep's
            // log-spaced vector; the single-point (64), graded
            // work, and DC-crossing caps are inherited from
            // `PacOptions::validate` inside the core entry, and the
            // PSS step caps (`4H + 1..=20_000`) from
            // `PacTrajectory::validate`, all surfacing by name as
            // runtime simulation errors. PAC measure experiments
            // remain HB-trajectory only (deferred PSS-trajectory
            // experiments): no experiment wiring reaches this arm.
            // The summary sweep is the `k = 0` preview only
            // (`<node>|mag|` signals, the AC precedent, under the
            // `MAX_SUMMARY_SIGNALS` cap); the persisted result set
            // carries the full sideband contract (see
            // `pac_persisted_signals`). `summary.iterations` remains
            // the trajectory's `hb_newton_iterations` (on the PSS
            // path: the shooting iterations, per the solution
            // reinterpretation).
            let input_source = resolve_pac_input_source(circuit, input_source)?;
            let input_frequencies =
                crate::ac_frequencies(*start_frequency, *stop_frequency, *points)?;
            let options = PacOptions {
                period: *period,
                harmonics: *harmonics,
                input_source: input_source.clone(),
                input_frequencies,
            };
            let solution = circuit.periodic_ac_with_trajectory(
                &options,
                pac_trajectory_for(*trajectory_steps, *autonomous),
                accuracy,
            )?;
            let unit = pac_probe_unit(circuit, &input_source);
            summary.iterations = solution.hb_newton_iterations;
            summary.pac = Some(PacSummary {
                period: solution.period,
                harmonics: solution.harmonics,
                samples_per_period: solution.samples_per_period,
                input_source,
                residual_ratio: solution.residual_ratio,
                tail_ratio: solution.tail_ratio,
                hb_newton_iterations: solution.hb_newton_iterations,
                hb_residual_ratio: solution.hb_residual_ratio,
                hb_tail_ratio: solution.hb_tail_ratio,
                trajectory: solution.trajectory,
                trajectory_phase_time: solution.trajectory_phase_time,
                pss_period_evaluations: solution.pss_period_evaluations,
            });
            summary.sweep = Some(pac_k0_summary(&solution, unit));
            if persist {
                stored = Some(ResultSet::new(
                    manifest.clone(),
                    pac_persisted_signals(&solution, unit),
                )?);
            }
        }
        Analysis::Pxf {
            period,
            harmonics,
            input_sources,
            start_frequency,
            stop_frequency,
            points,
            trajectory_steps,
            autonomous,
        } => {
            // Periodic transfer functions about the selected
            // trajectory at these options (library trajectory
            // budgets; the run's accuracy mode threads into the
            // core solve): `trajectory_steps == 0` is the HB
            // trajectory, any positive count is one PSS shooting
            // trajectory shared by every probe (see
            // `pac_trajectory_for`). Each named probe is
            // resolved here with the `resolve_pxf_input_sources`
            // pattern as well as in `Analysis::resolve`: entry
            // points resolve before dispatch, so this is
            // idempotent there, and a direct `run_bound` caller
            // naming an unknown source still gets the named
            // rejection; unlike PAC there is NO defaulting — an
            // empty list or blank entry passes through and is
            // rejected by name by `PxfOptions::validate` inside
            // the core entry (as are the >8-probe, duplicate,
            // points, TOTAL-work `probes * points * block^3`, and
            // DC-crossing caps, and the PSS step caps
            // `4H + 1..=20_000` from `PacTrajectory::validate`,
            // all surfacing as runtime simulation errors). The
            // input frequencies are the AC sweep's log-spaced
            // vector, per probe. PXF measure experiments remain
            // HB-trajectory only (deferred PSS-trajectory
            // experiments): no experiment wiring reaches this arm.
            // The summary sweep is the FIRST probe's `k = 0`
            // preview only (`<node>|mag|` signals, the PAC preview
            // contract, under the `MAX_SUMMARY_SIGNALS` cap); the
            // persisted result set carries the full contract (see
            // `pxf_persisted_signals`). Cost, honestly: one
            // trajectory (HB, or one PSS shooting run) plus
            // `probes * points` dense LU solves — the core
            // re-assembles and re-solves per (probe, frequency)
            // pair (no multi-RHS or factorization reuse), bounded
            // by the total-work cap (the PSS trajectory cost is
            // bounded separately by the step cap, not that cap).
            // `summary.iterations` remains the trajectory's
            // `hb_newton_iterations` (PSS path: shooting
            // iterations, per the solution reinterpretation).
            let input_sources = resolve_pxf_input_sources(circuit, input_sources)?;
            let input_frequencies =
                crate::ac_frequencies(*start_frequency, *stop_frequency, *points)?;
            let options = PxfOptions {
                period: *period,
                harmonics: *harmonics,
                input_sources: input_sources.clone(),
                input_frequencies,
            };
            let solution = circuit.periodic_pxf_with_trajectory(
                &options,
                pac_trajectory_for(*trajectory_steps, *autonomous),
                accuracy,
            )?;
            let probe_units: Vec<&str> = solution
                .input_sources
                .iter()
                .map(|source| pac_probe_unit(circuit, source))
                .collect();
            summary.iterations = solution.hb_newton_iterations;
            summary.pxf = Some(PxfSummary {
                period: solution.period,
                harmonics: solution.harmonics,
                samples_per_period: solution.samples_per_period,
                input_sources: solution.input_sources.clone(),
                points: solution.input_frequencies.len(),
                residual_ratio: solution.residual_ratio,
                tail_ratio: solution.tail_ratio,
                hb_newton_iterations: solution.hb_newton_iterations,
                hb_residual_ratio: solution.hb_residual_ratio,
                hb_tail_ratio: solution.hb_tail_ratio,
                trajectory: solution.trajectory,
                trajectory_phase_time: solution.trajectory_phase_time,
                pss_period_evaluations: solution.pss_period_evaluations,
            });
            summary.sweep = Some(pxf_k0_summary(&solution, &probe_units));
            if persist {
                stored = Some(ResultSet::new(
                    manifest.clone(),
                    pxf_persisted_signals(&solution, &probe_units),
                )?);
            }
        }
        Analysis::Pnoise {
            period,
            harmonics,
            output_node,
            start_frequency,
            stop_frequency,
            points,
            trajectory_steps,
            input_source,
            conversion_sideband,
            autonomous,
        } => {
            // Periodic noise about the selected trajectory at
            // these options (library trajectory budgets; the
            // run's accuracy mode threads into the core solve):
            // `trajectory_steps == 0` is the HB trajectory, any
            // positive count is the PSS shooting trajectory (see
            // `pac_trajectory_for`). The output node is
            // resolved here with the `resolve_pnoise_output_node`
            // pattern as well as in `Analysis::resolve`: entry
            // points resolve before dispatch, so this is
            // idempotent there, and a direct `run_bound` caller
            // naming no output node (empty string) still gets the
            // documented default (the first non-ground node), and
            // an unknown name the named unknown-output-node
            // rejection. The referral probe is resolved here
            // with the `resolve_pnoise_input_source` pattern as
            // well as in `Analysis::resolve` (the PAC arm's
            // resolved-name flow): entry points resolve before
            // dispatch against the bound circuit, so this is
            // idempotent there, the resolved/stored bound name
            // is what the core options carry, and a direct
            // `run_bound` caller naming an unknown/non-source
            // probe still gets the named rejection (a blank
            // `Some(..)` passes through to the core's named
            // blank-probe refusal). The output frequencies are
            // the AC sweep's log-spaced vector; the single-point
            // (64), graded work (no source multiplier, x2 with
            // referral on), derived-`f_in` positivity/DC-crossing,
            // and zero-gain caps are inherited from
            // `PnoiseOptions::validate` / the core run inside
            // the core entry, and the PSS step caps
            // (`4H + 1..=20_000`) from `PacTrajectory::validate`,
            // all surfacing by name as runtime simulation errors.
            // Noise parameters are the library defaults
            // unmodified: flicker is included at the default
            // `KF = 1e-25` (POST convention, exactly as OP
            // noise runs it), `gamma = 2/3` is consumed by the
            // core as the MOSFET thermal prefactor, and
            // `temperature_k` is validated but superseded
            // inside the core by the circuit effective
            // (HB-context) temperature — the documented spike
            // semantics, so a circuit temperature corner
            // applies. The flicker parameters fold into the
            // run identity presence-keyed on `KF > 0` (see
            // `pnoise_flicker_identity` and the variant docs),
            // so this unpin is a loud, intended breaking
            // identity change for fresh PNoise arm runs only;
            // persisted legacy manifests are read verbatim
            // and are never recomputed on read.
            // Full mode (WG evidence): the summary sweep and the
            // persisted set carry the full `output_density` as the
            // `outputDensity` signal (V^2/Hz, the noise
            // precedent), over the output-frequency axis, unchanged
            // whether referral is on or off. Cost is one adjoint LU
            // per output point (no source multiplier), plus one
            // forward PXF LU per output point with referral on.
            // Experiments are deferred (Phase-1 surfaces only, no
            // referral arguments): no experiment wiring reaches this
            // arm. `summary.iterations` remains the trajectory's
            // `hb_newton_iterations` (PSS path: shooting
            // iterations, per the solution reinterpretation).
            // Input referral (phase-2 surface of the D1 core pair):
            // this arm constructs the core options with the resolved
            // `input_source` / `conversion_sideband`, so referral-off
            // runs keep the legacy identity and densities, and core
            // referral refusals (work x2, derived-axis DC crossing /
            // `f_in <= 0`, zero gain) surface by name through the
            // existing core-to-runtime conversion. The persisted
            // second signal and the summary-sweep preview are built
            // in `pnoise_persisted_signals` / `pnoise_summary` below
            // (persisted contract normative on the derived input
            // axis; the sweep preview is index-aligned on the
            // output axis — see those helpers).
            let output_node = resolve_pnoise_output_node(circuit, output_node)?;
            let input_source = resolve_pnoise_input_source(circuit, input_source)?;
            let output_frequencies =
                crate::ac_frequencies(*start_frequency, *stop_frequency, *points)?;
            let options = PnoiseOptions {
                period: *period,
                harmonics: *harmonics,
                output_node: output_node.clone(),
                output_frequencies,
                noise: NoiseParameters::default(),
                input_source: input_source.clone(),
                conversion_sideband: *conversion_sideband,
            };
            let solution = circuit.periodic_noise_with_trajectory(
                &options,
                pac_trajectory_for(*trajectory_steps, *autonomous),
                accuracy,
            )?;
            summary.iterations = solution.hb_newton_iterations;
            summary.pnoise = Some(PnoiseSummary {
                period: solution.period,
                harmonics: solution.harmonics,
                samples_per_period: solution.samples_per_period,
                output_node: solution.output_node.clone(),
                points: solution.frequencies.len(),
                residual_ratio: solution.residual_ratio,
                tail_ratio: solution.tail_ratio,
                trajectory: solution.trajectory,
                trajectory_phase_time: solution.trajectory_phase_time,
                pss_period_evaluations: solution.pss_period_evaluations,
                hb_newton_iterations: solution.hb_newton_iterations,
                hb_residual_ratio: solution.hb_residual_ratio,
                hb_tail_ratio: solution.hb_tail_ratio,
                included_source_count: solution.included_source_count,
                excluded_source_count: solution.excluded_source_count,
                included_source_classes: solution.included_source_classes.clone(),
                excluded_source_classes: solution.excluded_source_classes.clone(),
                cross_term_max_fraction: solution.cross_term_fraction_max,
                integrated_output_variance: solution.integrate(),
                input_source: solution.input_source.clone(),
                conversion_sideband: solution.conversion_sideband,
                integrated_input_variance: solution.integrated_input_variance,
            });
            let referral_unit = input_source
                .as_deref()
                .map(|source| source_noise_unit(circuit, source));
            summary.sweep = Some(pnoise_summary(&solution, referral_unit));
            if persist {
                stored = Some(ResultSet::new(
                    manifest.clone(),
                    pnoise_persisted_signals(&solution, referral_unit),
                )?);
            }
        }
        Analysis::Ac {
            start_frequency,
            stop_frequency,
            points,
        } => {
            let (set, iterations) = circuit.ac_results_with_accuracy(
                manifest.clone(),
                *start_frequency,
                *stop_frequency,
                *points,
                accuracy,
            )?;
            summary.iterations = iterations;
            summary.sweep = Some(result_set_summary(&set));
            if persist {
                stored = Some(set);
            }
        }
        Analysis::Noise {
            start_frequency,
            stop_frequency,
            points,
            output_node,
            input_source,
        } => {
            let output_node = output_node.as_deref().unwrap_or("");
            let input_source = input_source.as_deref().unwrap_or("");
            let noise = circuit.noise(
                output_node,
                input_source,
                *start_frequency,
                *stop_frequency,
                *points,
            )?;
            let unit = source_noise_unit(circuit, input_source);
            summary.sweep = Some(noise_summary(&noise, unit));
            summary.noise = Some(NoiseSummary {
                output_node: output_node.to_string(),
                input_source: input_source.to_string(),
                integrated_output_variance: noise.integrated_output_variance,
                integrated_input_variance: noise.integrated_input_variance,
            });
            if persist {
                let signals = vec![
                    Signal {
                        name: "outputDensity".to_string(),
                        unit: "V^2/Hz".to_string(),
                        axis: noise.frequencies.clone(),
                        values: noise.output_density.clone(),
                    },
                    Signal {
                        name: "inputReferred".to_string(),
                        unit: unit.to_string(),
                        axis: noise.frequencies.clone(),
                        values: noise.input_referred.clone(),
                    },
                ];
                stored = Some(ResultSet::new(manifest.clone(), signals)?);
            }
        }
    }

    if persist {
        let stored = stored.ok_or_else(|| {
            SimulationError::runtime("simulation produced no result set to persist")
        })?;
        let directory = results_root(root).join(&summary.run_id);
        ResultStore::save(&directory, &stored)?;
        summary.persisted_run = Some(summary.run_id.clone());
    }
    Ok(summary)
}

/// Sweep summary of a transient solution: every non-ground node, over time.
fn transient_summary(waveforms: &TransientSolution) -> SweepSummary {
    let mut signals = Vec::new();
    let mut truncated = false;
    for (name, values) in &waveforms.traces {
        if name == "0" {
            continue;
        }
        if signals.len() == MAX_SUMMARY_SIGNALS {
            truncated = true;
            break;
        }
        let signal = signal_summary(name, "V", &waveforms.times, values);
        truncated |= signal.preview.len() < signal.samples;
        signals.push(signal);
    }
    SweepSummary {
        points: waveforms.times.len(),
        sampled: waveforms.times.len().min(MAX_SUMMARY_POINTS),
        start: waveforms.times.first().copied().unwrap_or(0.0),
        stop: waveforms.times.last().copied().unwrap_or(0.0),
        truncated,
        signals,
    }
}

/// Sweep summary of a stored result set: each signal's own axis and values.
fn result_set_summary(results: &ResultSet) -> SweepSummary {
    let mut signals = Vec::new();
    let mut truncated = results.signals().len() > MAX_SUMMARY_SIGNALS;
    for signal in results.signals().values().take(MAX_SUMMARY_SIGNALS) {
        let summary = signal_summary(&signal.name, &signal.unit, &signal.axis, &signal.values);
        truncated |= summary.preview.len() < summary.samples;
        signals.push(summary);
    }
    let axis = results
        .signals()
        .values()
        .next()
        .map(|signal| signal.axis.as_slice())
        .unwrap_or(&[]);
    SweepSummary {
        points: axis.len(),
        sampled: axis.len().min(MAX_SUMMARY_POINTS),
        start: axis.first().copied().unwrap_or(0.0),
        stop: axis.last().copied().unwrap_or(0.0),
        truncated,
        signals,
    }
}

/// Sweep summary of a PAC analysis: the `k = 0` preview only.
///
/// One `<node>|mag|` signal per non-ground node (the AC precedent)
/// over the input-frequency axis, holding the `k = 0` sideband
/// magnitudes, under the [`MAX_SUMMARY_SIGNALS`] cap — the
/// transient-summary conversion adapted to a frequency axis. The
/// summary sweep is a bounded preview, not the contract: the
/// persisted result set carries every sideband (see
/// `pac_persisted_signals`), while this preview drops them.
fn pac_k0_summary(solution: &PacSolution, unit: &str) -> SweepSummary {
    let mut signals = Vec::new();
    let mut truncated = false;
    if let Some(k_index) = solution
        .sideband_offsets
        .iter()
        .position(|&offset| offset == 0)
    {
        for (node_index, node) in solution.nodes.iter().enumerate().skip(1) {
            if signals.len() == MAX_SUMMARY_SIGNALS {
                truncated = true;
                break;
            }
            let values: Vec<f64> = solution
                .values
                .iter()
                .map(|per_frequency| per_frequency[k_index][node_index].magnitude())
                .collect();
            let signal = signal_summary(
                &format!("{node}|mag|"),
                unit,
                &solution.input_frequencies,
                &values,
            );
            truncated |= signal.preview.len() < signal.samples;
            signals.push(signal);
        }
    }
    SweepSummary {
        points: solution.input_frequencies.len(),
        sampled: solution.input_frequencies.len().min(MAX_SUMMARY_POINTS),
        start: solution.input_frequencies.first().copied().unwrap_or(0.0),
        stop: solution.input_frequencies.last().copied().unwrap_or(0.0),
        truncated,
        signals,
    }
}

/// The persisted PAC signals: the full sideband contract.
///
/// One `<node>|sb{k:+}|mag|` signal per non-ground node and
/// sideband offset `k` (ground excluded, as in
/// [`PacSolution::nodes`]), over the input-frequency axis, holding
/// `|values[f][k][node]|` per input frequency `f`. The format
/// signs every offset, so `k = 0` reads `sb+0`.
fn pac_persisted_signals(solution: &PacSolution, unit: &str) -> Vec<Signal> {
    let mut signals = Vec::new();
    for (node_index, node) in solution.nodes.iter().enumerate().skip(1) {
        for (k_index, offset) in solution.sideband_offsets.iter().enumerate() {
            let values: Vec<f64> = solution
                .values
                .iter()
                .map(|per_frequency| per_frequency[k_index][node_index].magnitude())
                .collect();
            signals.push(Signal {
                name: format!("{node}|sb{offset:+}|mag|"),
                unit: unit.to_string(),
                axis: solution.input_frequencies.clone(),
                values,
            });
        }
    }
    signals
}

/// Sweep summary of a PXF analysis: the FIRST probe's `k = 0`
/// preview only.
///
/// One `<node>|mag|` signal per non-ground node (the PAC preview
/// contract) over the input-frequency axis, holding the first
/// probe's (list order) `k = 0` sideband magnitudes under that
/// probe's unit, under the [`MAX_SUMMARY_SIGNALS`] cap. The
/// summary sweep is a bounded preview, not the contract: the
/// persisted result set carries every probe and sideband (see
/// `pxf_persisted_signals`), while this preview drops all but the
/// first probe's carrier sideband.
fn pxf_k0_summary(solution: &PxfSolution, probe_units: &[&str]) -> SweepSummary {
    let mut signals = Vec::new();
    let mut truncated = false;
    if let Some(k_index) = solution
        .sideband_offsets
        .iter()
        .position(|&offset| offset == 0)
        && let Some(first_probe) = solution.values.first()
    {
        let unit = probe_units.first().copied().unwrap_or("V");
        for (node_index, node) in solution.nodes.iter().enumerate().skip(1) {
            if signals.len() == MAX_SUMMARY_SIGNALS {
                truncated = true;
                break;
            }
            let values: Vec<f64> = first_probe
                .iter()
                .map(|per_frequency| per_frequency[k_index][node_index].magnitude())
                .collect();
            let signal = signal_summary(
                &format!("{node}|mag|"),
                unit,
                &solution.input_frequencies,
                &values,
            );
            truncated |= signal.preview.len() < signal.samples;
            signals.push(signal);
        }
    }
    SweepSummary {
        points: solution.input_frequencies.len(),
        sampled: solution.input_frequencies.len().min(MAX_SUMMARY_POINTS),
        start: solution.input_frequencies.first().copied().unwrap_or(0.0),
        stop: solution.input_frequencies.last().copied().unwrap_or(0.0),
        truncated,
        signals,
    }
}

/// The persisted PXF signals: the full probe/sideband contract.
///
/// One `{probe}|{node}|sb{k:+}|mag|` signal per probe (in
/// `solution.input_sources` order — the RESOLVED bound element
/// name, exactly as stored in the solution), per non-ground node,
/// and per sideband offset `k` (in that nesting order), over the
/// input-frequency axis, holding `|values[p][f][k][node]|` per
/// input frequency `f`. The format signs every offset, so `k = 0`
/// reads `sb+0`. Units are per probe: `V` for a voltage-source
/// probe, `V/A` for a current-source probe (the bound element kind
/// via [`pac_probe_unit`]).
fn pxf_persisted_signals(solution: &PxfSolution, probe_units: &[&str]) -> Vec<Signal> {
    let mut signals = Vec::new();
    for (probe_index, probe) in solution.input_sources.iter().enumerate() {
        let unit = probe_units.get(probe_index).copied().unwrap_or("V");
        for (node_index, node) in solution.nodes.iter().enumerate().skip(1) {
            for (k_index, offset) in solution.sideband_offsets.iter().enumerate() {
                let values: Vec<f64> = solution.values[probe_index]
                    .iter()
                    .map(|per_frequency| per_frequency[k_index][node_index].magnitude())
                    .collect();
                signals.push(Signal {
                    name: format!("{probe}|{node}|sb{offset:+}|mag|"),
                    unit: unit.to_string(),
                    axis: solution.input_frequencies.clone(),
                    values,
                });
            }
        }
    }
    signals
}

/// Sweep summary of a noise analysis: output and input-referred densities.
fn noise_summary(noise: &NoiseResult, input_unit: &str) -> SweepSummary {
    let signals = vec![
        signal_summary(
            "outputDensity",
            "V^2/Hz",
            &noise.frequencies,
            &noise.output_density,
        ),
        signal_summary(
            "inputReferred",
            input_unit,
            &noise.frequencies,
            &noise.input_referred,
        ),
    ];
    SweepSummary {
        points: noise.frequencies.len(),
        sampled: noise.frequencies.len().min(MAX_SUMMARY_POINTS),
        start: noise.frequencies.first().copied().unwrap_or(0.0),
        stop: noise.frequencies.last().copied().unwrap_or(0.0),
        truncated: noise.frequencies.len() > MAX_SUMMARY_POINTS,
        signals,
    }
}

/// Sweep summary of a PNoise analysis: the full-mode output
/// density, plus — with referral on — a second preview signal.
///
/// Mirrors `noise_summary`'s `outputDensity` signal (name and
/// `V^2/Hz` unit, the OP-noise precedent) over the output
/// frequencies. The referral preview is deliberately
/// index-aligned on the OUTPUT axis: its sample at index `i`
/// pairs the output-axis coordinate `frequencies[i]` (the axis
/// every signal in this sweep shares) with
/// `input_referred[i]`, whose normative frequency is the
/// derived `f_in,i = frequencies[i] - κ*f0` — i.e. preview
/// index `i` <-> `f_in,i`, not `<-> frequencies[i]` as an
/// input-frequency coordinate. The persisted contract
/// ([`pnoise_persisted_signals`]) is normative on the derived
/// `f_in` axis; this preview only preserves the index-aligned
/// carried values under the shared-axis sweep shape (the
/// investigation §7 minor detail). With referral off the sweep
/// is the single legacy `outputDensity` signal.
fn pnoise_summary(solution: &PnoiseSolution, referral_unit: Option<&str>) -> SweepSummary {
    let mut signals = vec![signal_summary(
        "outputDensity",
        "V^2/Hz",
        &solution.frequencies,
        &solution.output_density,
    )];
    if let Some(referred) = &solution.input_referred {
        signals.push(signal_summary(
            "inputReferred",
            referral_unit.unwrap_or("1/Hz"),
            &solution.frequencies,
            referred,
        ));
    }
    SweepSummary {
        points: solution.frequencies.len(),
        sampled: solution.frequencies.len().min(MAX_SUMMARY_POINTS),
        start: solution.frequencies.first().copied().unwrap_or(0.0),
        stop: solution.frequencies.last().copied().unwrap_or(0.0),
        truncated: solution.frequencies.len() > MAX_SUMMARY_POINTS,
        signals,
    }
}

/// The persisted PNoise signals: the full density contract.
///
/// `outputDensity` (V^2/Hz, the OP-noise precedent) over the
/// output-frequency axis, always — unchanged with referral on.
/// With referral on, a second `inputReferred` signal (the
/// OP-noise precedent name) over the DERIVED input axis
/// (`solution.input_frequencies`, `f_in = f_out - κ*f0`),
/// holding `solution.input_referred`, unit by probe element
/// kind via [`source_noise_unit`] (V^2/Hz for a voltage probe,
/// A^2/Hz for a current probe). This persisted contract is
/// normative on the input axis; the summary-sweep preview is
/// only index-aligned on the output axis (see
/// [`pnoise_summary`]). With referral off this is the single
/// legacy signal.
fn pnoise_persisted_signals(solution: &PnoiseSolution, referral_unit: Option<&str>) -> Vec<Signal> {
    let mut signals = vec![Signal {
        name: "outputDensity".to_string(),
        unit: "V^2/Hz".to_string(),
        axis: solution.frequencies.clone(),
        values: solution.output_density.clone(),
    }];
    if let (Some(axis), Some(values)) = (&solution.input_frequencies, &solution.input_referred) {
        signals.push(Signal {
            name: "inputReferred".to_string(),
            unit: referral_unit.unwrap_or("1/Hz").to_string(),
            axis: axis.clone(),
            values: values.clone(),
        });
    }
    signals
}

/// Project id and revision of the snapshot at `root`.
///
/// A non-persisted run against a root with no snapshot falls back to
/// [`UNVERSIONED_PROJECT_ID`] at revision zero, so a bare schematic store is
/// still simulatable; every other failure, and any persisted run, is an error.
fn project_identity(root: &Path, required: bool) -> Result<(String, u64), SimulationError> {
    match ProjectStore::open(root) {
        Ok(store) => {
            let snapshot = store.snapshot();
            Ok((snapshot.project_id.to_hex(), snapshot.revision.0))
        }
        Err(ProjectStoreError::Io(error))
            if !required && error.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok((UNVERSIONED_PROJECT_ID.to_string(), 0))
        }
        Err(error) => Err(SimulationError::runtime(error.to_string())),
    }
}

/// Binds a flattened netlist to the structural and compact-model packages.
///
/// The structural package decides which device names exist; the model package
/// supplies the electrical cards. Unknown names are errors, never defaults.
fn bind_circuit(
    flattened: &Netlist,
    package: &DevicePackage,
    models: &DeviceModelPackage,
) -> Result<Circuit, SimulationError> {
    let top_circuit = flattened
        .circuits()
        .get(flattened.top())
        .ok_or_else(|| SimulationError::runtime("netlist top circuit is missing"))?;
    let mut level1_models = BTreeMap::new();
    let mut all_level1 = true;
    for instance in top_circuit.instances().values() {
        if instance.kind != DeviceKind::Mosfet {
            continue;
        }
        if mosfet_model(package, &instance.model_or_value).is_none() {
            return Err(SimulationError::runtime(format!(
                "unknown MOSFET model '{}' in package '{}'",
                instance.model_or_value,
                package.name()
            )));
        }
        match models.device(&instance.model_or_value) {
            Some(DeviceModel::Level1(card)) => {
                level1_models.insert(instance.model_or_value.clone(), *card);
            }
            Some(DeviceModel::Bsim4(_)) => all_level1 = false,
            // A diode card is not a MOSFET model in this package.
            Some(DeviceModel::Diode(_)) | None => {
                return Err(SimulationError::runtime(format!(
                    "unknown MOSFET model '{}' in model package '{}'",
                    instance.model_or_value, models.name
                )));
            }
        }
    }
    // Diode cards are read directly from the model package (the
    // binder's MOSFET pattern; no `mosfet_model`-style structural
    // accessor is needed for card values), keyed by the instance's
    // model name. A diode name with no diode card stays out of the
    // map, so the binder's diode lookup still names it as an
    // unknown diode model instead of defaulting. The non-Level-1
    // branch derives the same map inside
    // [`from_netlist_with_model_package`].
    let mut diode_models = BTreeMap::new();
    for instance in top_circuit.instances().values() {
        if instance.kind != DeviceKind::Diode {
            continue;
        }
        if let Some(DeviceModel::Diode(card)) = models.device(&instance.model_or_value) {
            diode_models.insert(instance.model_or_value.clone(), *card);
        }
    }
    if all_level1 {
        from_netlist(flattened, &level1_models, &diode_models).map_err(SimulationError::from)
    } else {
        from_netlist_with_model_package(flattened, models).map_err(SimulationError::from)
    }
}

/// The node whose voltage a DC sweep reports: the swept source's positive node.
fn swept_node(circuit: &Circuit, source: &str) -> Option<String> {
    for element in circuit.elements() {
        match element {
            crate::Element::VoltageSource { name, positive, .. }
            | crate::Element::CurrentSource { name, positive, .. }
                if name == source =>
            {
                return circuit.node_names().get(*positive).cloned();
            }
            _ => {}
        }
    }
    None
}

/// Renders a finite number with `digits` significant digits.
///
/// Ordinary magnitudes use positional notation; very small or very large
/// values use scientific notation. Trailing zeros are removed from a
/// fractional part, so `0.5` prints as `0.5` and `2.0` as `2`.
pub fn significant(value: f64, digits: usize) -> Result<String, String> {
    if !value.is_finite() {
        return Err(format!("simulation produced a non-finite value {value}"));
    }
    if value == 0.0 {
        return Ok("0".to_string());
    }
    let exponent = value.abs().log10().floor() as i32;
    if exponent >= -4 && exponent < digits as i32 {
        let decimals = (digits as i32 - 1 - exponent).max(0) as usize;
        let mut text = format!("{value:.decimals$}");
        if text.contains('.') {
            while text.ends_with('0') {
                text.pop();
            }
            if text.ends_with('.') {
                text.pop();
            }
        }
        return Ok(text);
    }
    Ok(format!("{:.*e}", digits - 1, value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voltages_use_six_significant_digits() {
        assert_eq!(significant(0.0, 6).unwrap(), "0");
        assert_eq!(significant(-0.0, 6).unwrap(), "0");
        assert_eq!(significant(0.5, 6).unwrap(), "0.5");
        assert_eq!(significant(2.0, 6).unwrap(), "2");
        assert_eq!(significant(1.234_567_89, 6).unwrap(), "1.23457");
        assert_eq!(significant(1.0e-6, 6).unwrap(), "1.00000e-6");
        assert!(significant(f64::NAN, 6).is_err());
        assert!(significant(f64::INFINITY, 6).is_err());
    }

    #[test]
    fn supported_models_are_named() {
        let package = DevicePackage::sky130_style();
        assert!(mosfet_model(&package, "nmos").is_some());
        assert!(mosfet_model(&package, "pmos").is_some());
        // Non-MOSFET devices and unknown names have no MOSFET model.
        assert!(mosfet_model(&package, "res").is_none());
        assert!(mosfet_model(&package, "nope").is_none());
    }

    #[test]
    fn demo_mosfet_cards_order_nmos_stronger_than_pmos() {
        // Issue #21: the demo cards had PMOS kp twice NMOS kp.
        let package = DevicePackage::sky130_style();
        let nmos = mosfet_model(&package, "nmos").unwrap();
        let pmos = mosfet_model(&package, "pmos").unwrap();
        assert!(
            nmos.kp > pmos.kp,
            "nmos kp {} must exceed pmos kp {}",
            nmos.kp,
            pmos.kp
        );
    }

    #[test]
    fn only_the_builtin_packages_are_selectable() {
        assert!(device_package("sky130_style").is_some());
        assert!(device_package("gf180_style").is_some());
        assert!(device_package("acme").is_none());
    }

    #[test]
    fn only_the_builtin_model_packages_are_selectable() {
        let level1 = device_model_package("open_demo_level1").unwrap();
        assert_eq!(level1.name, "open_demo_level1");
        assert!(!level1.qualified);
        let bsim4 = device_model_package("open_demo_bsim4").unwrap();
        assert_eq!(bsim4.name, "open_demo_bsim4");
        assert!(!bsim4.qualified);
        assert!(device_model_package("acme").is_none());
    }

    #[test]
    fn run_identity_uses_the_first_eight_fnv_digits() {
        let (run, hash) = run_identity("divider", "op", ".subckt divider\n.ends divider\n");
        assert_eq!(run, format!("divider-op-{hash}"));
        assert_eq!(hash.len(), 8);
        assert!(hash.bytes().all(|byte| byte.is_ascii_hexdigit()));
        // Deterministic for the same canonical netlist.
        assert_eq!(
            (run, hash),
            run_identity("divider", "op", ".subckt divider\n.ends divider\n")
        );
    }

    #[test]
    fn analysis_parameters_change_the_run_identity() {
        let canonical = ".subckt divider\n.ends divider\n";
        let base = format!("{canonical}model-package: open_demo_level1\n");
        let op = format!("{base}{}", Analysis::Op.identity_text());
        let dc_a = format!(
            "{base}{}",
            Analysis::Dc {
                source: "V_V1".to_string(),
                start: 0.0,
                stop: 1.0,
                step: 0.1,
            }
            .identity_text()
        );
        let dc_b = format!(
            "{base}{}",
            Analysis::Dc {
                source: "V_V1".to_string(),
                start: 0.0,
                stop: 2.0,
                step: 0.1,
            }
            .identity_text()
        );
        assert_ne!(
            run_identity("divider", "op", &op),
            run_identity("divider", "dc", &dc_a)
        );
        // Same analysis, different parameters: different hash.
        assert_ne!(dc_a, dc_b);

        // Each analysis has its own identity text.
        let tran = Analysis::Tran {
            time_step: 1e-11,
            stop_time: 1e-9,
        }
        .identity_text();
        let ac = Analysis::Ac {
            start_frequency: 1e3,
            stop_frequency: 1e9,
            points: 5,
        }
        .identity_text();
        let noise = Analysis::Noise {
            start_frequency: 1e3,
            stop_frequency: 1e9,
            points: 5,
            output_node: Some("out".to_string()),
            input_source: Some("VIN".to_string()),
        }
        .identity_text();
        let all = [&op, &dc_a, &tran, &ac, &noise];
        for (index, left) in all.iter().enumerate() {
            for right in all.iter().skip(index + 1) {
                assert_ne!(left, right);
            }
        }
    }

    #[test]
    fn noise_defaults_resolve_to_the_first_node_and_source() {
        let mut circuit = Circuit::new();
        let supply = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", supply, ground, 1.8);
        circuit.voltage_source("VIN", input, ground, 0.9);
        circuit.resistor("R1", output, ground, 1e3);
        let requested = Analysis::Noise {
            start_frequency: 1.0,
            stop_frequency: 1e6,
            points: 3,
            output_node: None,
            input_source: None,
        };
        let resolved = requested.resolve(&circuit).unwrap();
        // The first non-ground node is `vdd`; the first source is `VDD`.
        assert_eq!(
            resolved.identity_text(),
            Analysis::Noise {
                start_frequency: 1.0,
                stop_frequency: 1e6,
                points: 3,
                output_node: Some("vdd".to_string()),
                input_source: Some("VDD".to_string()),
            }
            .identity_text()
        );
        // Unknown names are errors, never silently replaced.
        assert!(
            Analysis::Noise {
                start_frequency: 1.0,
                stop_frequency: 1e6,
                points: 3,
                output_node: Some("missing".to_string()),
                input_source: None,
            }
            .resolve(&circuit)
            .is_err()
        );
        assert!(
            Analysis::Noise {
                start_frequency: 1.0,
                stop_frequency: 1e6,
                points: 3,
                output_node: None,
                input_source: Some("missing".to_string()),
            }
            .resolve(&circuit)
            .is_err()
        );
    }

    #[test]
    fn previews_keep_the_endpoints_and_the_cap() {
        assert_eq!(sample_indices(0, 16), Vec::<usize>::new());
        assert_eq!(sample_indices(1, 16), [0]);
        assert_eq!(sample_indices(3, 16), [0, 1, 2]);
        let indices = sample_indices(1000, 16);
        assert_eq!(indices.len(), 16);
        assert_eq!(indices[0], 0);
        assert_eq!(indices[15], 999);
        let axis: Vec<f64> = (0..100).map(|index| index as f64).collect();
        let values: Vec<f64> = axis.iter().map(|value| value * 2.0).collect();
        let summary = signal_summary("n", "V", &axis, &values);
        assert_eq!(summary.samples, 100);
        assert_eq!(summary.preview.len(), 16);
        assert_eq!(summary.preview[0], (0.0, 0.0));
        assert_eq!(summary.preview[15], (99.0, 198.0));
        assert_eq!(summary.minimum, 0.0);
        assert_eq!(summary.maximum, 198.0);
        assert_eq!(summary.first, 0.0);
        assert_eq!(summary.last, 198.0);
    }

    #[test]
    fn flicker_card_identity_folds_only_for_noise_analyses() {
        // Gate: absent overrides fold nothing (legacy identity
        // byte-identical); present overrides fold per-field,
        // sorted by instance name, for Noise/Pnoise only; an OP
        // run's identity is unchanged by the same cards (proven
        // through `run_bound` run ids below).
        let plain = MosfetModel {
            lambda: 0.0,
            gamma: 0.0,
            ..MosfetModel::nmos(0.4, 1.0e-3)
        };
        let build = |reverse: bool| {
            let mut circuit = Circuit::new();
            let vdd = circuit.node("vdd");
            let input = circuit.node("in");
            let output = circuit.node("out");
            let ground = circuit.ground();
            circuit.voltage_source("VDD", vdd, ground, 3.3);
            circuit.voltage_source_ac("VIN", input, ground, 0.6, crate::Complex::real(1.0));
            circuit.resistor("RD", vdd, output, 1_000.0);
            let bsim = icstudio_models::Bsim4Subset {
                flicker_kf: Some(0.0),
                ..icstudio_models::Bsim4Subset::default()
            };
            let m1 = MosfetModel {
                flicker_kf: Some(4.0e-25),
                ..plain
            };
            let m2 = MosfetModel {
                flicker_af: Some(2.0),
                ..plain
            };
            if reverse {
                circuit.mosfet("M2", output, input, ground, ground, 10.0, 1.0, m2);
                circuit.bsim4_mosfet("M0", output, input, ground, ground, bsim);
                circuit.mosfet("M1", output, input, ground, ground, 10.0, 1.0, m1);
            } else {
                circuit.mosfet("M1", output, input, ground, ground, 10.0, 1.0, m1);
                circuit.bsim4_mosfet("M0", output, input, ground, ground, bsim);
                circuit.mosfet("M2", output, input, ground, ground, 10.0, 1.0, m2);
            }
            // A no-override device emits no line.
            circuit.mosfet("M3", output, input, ground, ground, 10.0, 1.0, plain);
            circuit
        };
        let noise = Analysis::Noise {
            start_frequency: 1_000.0,
            stop_frequency: 1_000.0,
            points: 1,
            output_node: Some("out".to_string()),
            input_source: Some("VIN".to_string()),
        };
        let pnoise = Analysis::Pnoise {
            period: 1.0e-6,
            harmonics: 5,
            output_node: "out".to_string(),
            start_frequency: 1_300_000.0,
            stop_frequency: 1_300_000.0,
            points: 1,
            trajectory_steps: 0,
            input_source: None,
            conversion_sideband: 0,
            autonomous: false,
        };
        let present = build(false);
        let expected = format!(
            "flickerCards M0:kf=0,af=-\n\
             flickerCards M1:kf={},af=-\n\
             flickerCards M2:kf=-,af=2\n",
            canonical_number(4.0e-25)
        );
        println!("flickerCard identity (present cases): {expected:?}");
        assert_eq!(flicker_card_identity(&present, &noise), expected);
        assert_eq!(flicker_card_identity(&present, &pnoise), expected);
        // Order-stable: element order never matters (sorted names).
        assert_eq!(flicker_card_identity(&build(true), &noise), expected);
        // Neither OP nor any other non-noise analysis folds cards.
        for analysis in [
            Analysis::Op,
            Analysis::Ac {
                start_frequency: 1_000.0,
                stop_frequency: 1_000.0,
                points: 1,
            },
            Analysis::Tran {
                time_step: 1.0e-9,
                stop_time: 1.0e-6,
            },
        ] {
            assert_eq!(
                flicker_card_identity(&present, &analysis),
                "",
                "{}",
                analysis.name()
            );
        }
        // End-to-end through `run_bound` (the only caller): OP run
        // ids are unchanged by card overrides, Noise run ids fold
        // them per-field, and absent cards keep the legacy run id.
        let op_circuit = |card: Option<(Option<f64>, Option<f64>)>| {
            let (flicker_kf, flicker_af) = card.unwrap_or((None, None));
            let mut circuit = Circuit::new();
            let vdd = circuit.node("vdd");
            let input = circuit.node("in");
            let output = circuit.node("out");
            let ground = circuit.ground();
            circuit.voltage_source("VDD", vdd, ground, 3.3);
            circuit.voltage_source_ac("VIN", input, ground, 0.6, crate::Complex::real(1.0));
            circuit.resistor("RD", vdd, output, 1_000.0);
            let model = MosfetModel {
                flicker_kf,
                flicker_af,
                ..plain
            };
            circuit.mosfet("M1", output, input, ground, ground, 10.0, 1.0, model);
            circuit
        };
        let root = package_unique_temp();
        let run = |card: Option<(Option<f64>, Option<f64>)>, analysis: &Analysis| {
            run_bound_for_test(
                &root,
                &op_circuit(card),
                analysis,
                AccuracyMode::Moderate,
                false,
            )
            .unwrap()
            .run_id()
            .to_string()
        };
        let op_plain = run(None, &Analysis::Op);
        let op_card = run(Some((Some(4.0e-25), Some(2.0))), &Analysis::Op);
        println!("flickerCard identity OP run ids: plain={op_plain} card={op_card}");
        assert_eq!(op_plain, op_card, "OP identity unchanged by flicker cards");
        let noise_plain = run(None, &noise);
        let noise_kf = run(Some((Some(4.0e-25), None)), &noise);
        let noise_af = run(Some((None, Some(2.0))), &noise);
        let noise_both = run(Some((Some(4.0e-25), Some(2.0))), &noise);
        println!(
            "flickerCard identity Noise run ids: plain={noise_plain} kf={noise_kf} \
             af={noise_af} both={noise_both}"
        );
        assert_ne!(noise_plain, noise_kf);
        assert_ne!(noise_plain, noise_af);
        assert_ne!(noise_kf, noise_af, "overrides fold per-field");
        assert_ne!(noise_both, noise_kf);
        assert_ne!(noise_both, noise_af);
        // Absent overrides are byte-identical legacy for Noise too:
        // the plain circuit's helper fold is empty.
        assert_eq!(flicker_card_identity(&op_circuit(None), &noise), "");
        assert_eq!(flicker_card_identity(&op_circuit(None), &pnoise), "");
    }

    #[test]
    fn absent_temperature_keeps_the_legacy_run_input_byte_identically() {
        let canonical = ".subckt divider\n.ends divider\n";
        let analysis = Analysis::Dc {
            source: "V_V1".to_string(),
            start: 0.0,
            stop: 1.0,
            step: 0.1,
        };
        let absent = run_input_text(
            canonical,
            "open_demo_level1",
            AccuracyMode::Moderate,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &analysis,
        );
        // The exact format in force before temperature corners existed.
        let legacy = format!(
            "{canonical}model-package: open_demo_level1\naccuracy: {}\nsolver: {}\nadaptive: false\n{}",
            AccuracyMode::Moderate.name(),
            SolverKind::Dense.name(),
            analysis.identity_text()
        );
        assert_eq!(absent, legacy);
        // A requested temperature adds exactly one line and a new identity,
        // including at the nominal temperature (see `run_input_text`).
        for temperature_k in [350.0, icstudio_models::NOMINAL_TEMPERATURE_K] {
            let corner = run_input_text(
                canonical,
                "open_demo_level1",
                AccuracyMode::Moderate,
                SolverKind::Dense,
                false,
                Some(temperature_k),
                None,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &analysis,
            );
            assert_ne!(corner, absent, "temperature {temperature_k} K");
            assert!(
                corner.contains(&format!(
                    "temperature: {}\n",
                    canonical_number(temperature_k)
                )),
                "corner identity must name its temperature: {corner:?}"
            );
        }
    }

    #[test]
    fn temperature_defaults_to_absent_and_validates_as_a_request() {
        let request = SimulationRequest::op("divider");
        assert_eq!(request.temperature_k, None);
        let request = request.with_temperature_k(Some(350.0));
        assert_eq!(request.temperature_k, Some(350.0));
        assert_eq!(request.with_temperature_k(None).temperature_k, None);

        for valid in [
            None,
            Some(350.0),
            Some(icstudio_models::NOMINAL_TEMPERATURE_K),
        ] {
            validate_temperature(valid).unwrap();
        }
        for invalid in [Some(0.0), Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            let error = validate_temperature(invalid).unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Request, "{invalid:?}");
            assert!(
                error.message().contains("temperature"),
                "invalid {invalid:?}: {}",
                error.message()
            );
        }
    }

    #[test]
    fn absent_supply_keeps_the_legacy_run_input_byte_identically() {
        let canonical = ".subckt divider\n.ends divider\n";
        let analysis = Analysis::Dc {
            source: "V_V1".to_string(),
            start: 0.0,
            stop: 1.0,
            step: 0.1,
        };
        let absent = run_input_text(
            canonical,
            "open_demo_level1",
            AccuracyMode::Moderate,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &analysis,
        );
        // The exact format in force before supply corners existed (and
        // still in force when no supply is requested).
        let legacy = format!(
            "{canonical}model-package: open_demo_level1\naccuracy: {}\nsolver: {}\nadaptive: false\n{}",
            AccuracyMode::Moderate.name(),
            SolverKind::Dense.name(),
            analysis.identity_text()
        );
        assert_eq!(absent, legacy);
        // A present override adds exactly one naming line and a new
        // identity, including an explicit 0.0 (a real 0 V rail) and a
        // negative rail; folding is `Some`-only.
        for volts in [0.0, 0.9, -1.8] {
            let corner = run_input_text(
                canonical,
                "open_demo_level1",
                AccuracyMode::Moderate,
                SolverKind::Dense,
                false,
                None,
                Some(("VDD", volts)),
                &BTreeMap::new(),
                &BTreeMap::new(),
                &analysis,
            );
            assert_ne!(corner, absent, "supply {volts} V");
            assert!(
                corner.contains(&format!("supply: VDD={}\n", canonical_number(volts))),
                "corner identity must name its supply: {corner:?}"
            );
        }
        // Temperature and supply lines compose: each present knob adds its
        // own line, in temperature-then-supply order.
        let both = run_input_text(
            canonical,
            "open_demo_level1",
            AccuracyMode::Moderate,
            SolverKind::Dense,
            false,
            Some(350.0),
            Some(("VDD", 0.9)),
            &BTreeMap::new(),
            &BTreeMap::new(),
            &analysis,
        );
        assert!(
            both.contains("temperature: 350\nsupply: VDD=0.9\n"),
            "{both:?}"
        );
    }

    #[test]
    fn absent_verilog_a_registry_keeps_the_legacy_run_input_and_present_folds() {
        let canonical = ".subckt divider\n.ends divider\n";
        let analysis = Analysis::Op;
        let absent = run_input_text(
            canonical,
            "open_demo_level1",
            AccuracyMode::Moderate,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &analysis,
        );
        // The exact format in force before Verilog-A registry binding.
        let legacy = format!(
            "{canonical}model-package: open_demo_level1\naccuracy: {}\nsolver: {}\nadaptive: false\n{}",
            AccuracyMode::Moderate.name(),
            SolverKind::Dense.name(),
            analysis.identity_text()
        );
        assert_eq!(absent, legacy);
        assert_eq!(verilog_a_identity_text(&BTreeMap::new()), "");

        // A non-empty registry folds a deterministic line: the same module
        // gives the same identity, a different module source a different
        // one, and insertion order never matters (sorted by module name).
        let source_1k = "module va_resistor(p, n);\n parameter real r = 1k;\n analog begin\n I(p,n) <+ V(p,n) / r;\n end\nendmodule\n";
        let source_2k = "module va_resistor(p, n);\n parameter real r = 2k;\n analog begin\n I(p,n) <+ V(p,n) / r;\n end\nendmodule\n";
        let mut registry_1k = BTreeMap::new();
        registry_1k.insert(
            "va_resistor".to_string(),
            crate::parse_verilog_a(source_1k).unwrap(),
        );
        let mut registry_2k = BTreeMap::new();
        registry_2k.insert(
            "va_resistor".to_string(),
            crate::parse_verilog_a(source_2k).unwrap(),
        );
        let identity = |registry: &BTreeMap<String, VerilogAModule>| {
            run_input_text(
                canonical,
                "open_demo_level1",
                AccuracyMode::Moderate,
                SolverKind::Dense,
                false,
                None,
                None,
                registry,
                &BTreeMap::new(),
                &analysis,
            )
        };
        let one = identity(&registry_1k);
        assert_eq!(one, identity(&registry_1k), "deterministic folding");
        assert_ne!(one, absent, "a bound module must not collide with absent");
        assert_ne!(
            one,
            identity(&registry_2k),
            "a different module source must fold differently"
        );
        assert!(one.contains("verilog-a: va_resistor="), "{one:?}");
    }

    #[test]
    fn absent_diode_models_keep_legacy_and_present_folds_all_four_fields() {
        let canonical = ".subckt divider\n.ends divider\n";
        let analysis = Analysis::Op;
        let identity = |diode_models: &BTreeMap<String, DiodeModel>| {
            run_input_text(
                canonical,
                "open_demo_level1",
                AccuracyMode::Moderate,
                SolverKind::Dense,
                false,
                None,
                None,
                &BTreeMap::new(),
                diode_models,
                &analysis,
            )
        };
        let absent = identity(&BTreeMap::new());
        // The exact format in force before diode cards folded (and still
        // in force when no cards are supplied).
        let legacy = format!(
            "{canonical}model-package: open_demo_level1\naccuracy: {}\nsolver: {}\nadaptive: false\n{}",
            AccuracyMode::Moderate.name(),
            SolverKind::Dense.name(),
            analysis.identity_text()
        );
        assert_eq!(absent, legacy);
        assert_eq!(diode_identity_text(&BTreeMap::new()), "");

        // A non-empty map always folds, even a card equal to the
        // defaults: presence is the key, so supplied cards never
        // collide with the absent-map run.
        let base = DiodeModel::default();
        let present = |card: DiodeModel| identity(&BTreeMap::from([("dmod".to_string(), card)]));
        assert_ne!(
            present(base),
            absent,
            "a supplied default card must not collide with absent"
        );
        assert_eq!(present(base), present(base), "deterministic folding");
        // Each of the four fields folds on its own. The thermal voltage
        // folds too although no `.model` card sets it: hand-built cards
        // can differ in it and it changes the bound circuit.
        for (label, card) in [
            (
                "IS",
                DiodeModel {
                    saturation_current: 1e-12,
                    ..base
                },
            ),
            (
                "N",
                DiodeModel {
                    emission: 1.2,
                    ..base
                },
            ),
            (
                "thermal voltage",
                DiodeModel {
                    thermal_voltage: 0.03,
                    ..base
                },
            ),
            ("XTI", DiodeModel { xti: 2.0, ..base }),
        ] {
            assert_ne!(present(card), present(base), "{label} must fold");
        }
        let expected_line = format!(
            "diode: dmod is={} n={} vt={} xti={}\n",
            canonical_number(base.saturation_current),
            canonical_number(base.emission),
            canonical_number(base.thermal_voltage),
            canonical_number(base.xti)
        );
        assert!(
            present(base).contains(&expected_line),
            "folded identity must name the card canonically: {:?}",
            present(base)
        );

        // Completeness fields fold presence-keyed: each non-default
        // field changes the identity on its own, and an all-defaults
        // card folds no suffix (the legacy line above is byte-identical).
        for (label, card) in [
            ("RS", DiodeModel { rs: 10.0, ..base }),
            (
                "CJO+PB",
                DiodeModel {
                    cjo: 2.0e-12,
                    pb: 0.8,
                    ..base
                },
            ),
            ("M", DiodeModel { m: 0.5, ..base }),
            ("PB", DiodeModel { pb: 0.8, ..base }),
            ("TT", DiodeModel { tt: 1.0e-9, ..base }),
            ("BV", DiodeModel { bv: 5.0, ..base }),
            (
                "IBV",
                DiodeModel {
                    ibv: 1.0e-3,
                    ..base
                },
            ),
        ] {
            assert_ne!(present(card), present(base), "{label} must fold");
        }
        let full = DiodeModel {
            rs: 10.0,
            cjo: 2.0e-12,
            m: 0.5,
            pb: 0.8,
            tt: 1.0e-9,
            bv: 5.0,
            ibv: 1.0e-3,
            ..base
        };
        let expected_suffix = format!(
            " rs={} cjo={} m={} pb={} tt={} bv={} ibv={}",
            canonical_number(full.rs),
            canonical_number(full.cjo),
            canonical_number(full.m),
            canonical_number(full.pb),
            canonical_number(full.tt),
            canonical_number(full.bv),
            canonical_number(full.ibv)
        );
        let full_line = format!(
            "diode: dmod is={} n={} vt={} xti={}{}\n",
            canonical_number(base.saturation_current),
            canonical_number(base.emission),
            canonical_number(base.thermal_voltage),
            canonical_number(base.xti),
            expected_suffix
        );
        assert!(
            present(full).contains(&full_line),
            "completeness suffix must append in fixed order: {:?}",
            present(full)
        );
        // The bound-circuit fold renders the identical legacy bytes for
        // a default card and the same suffix for a completeness card.
        let bound_line = |card: DiodeModel| {
            let mut circuit = Circuit::new();
            let out = circuit.node("out");
            let ground = circuit.ground();
            circuit.diode("D1", out, ground, card);
            bound_model_identity_text(&circuit)
        };
        assert_eq!(
            bound_line(base),
            format!(
                "boundModels D1:diode is={} n={} vt={} xti={}\n",
                canonical_number(base.saturation_current),
                canonical_number(base.emission),
                canonical_number(base.thermal_voltage),
                canonical_number(base.xti)
            )
        );
        assert_eq!(
            bound_line(full),
            format!(
                "boundModels D1:diode is={} n={} vt={} xti={}{}\n",
                canonical_number(base.saturation_current),
                canonical_number(base.emission),
                canonical_number(base.thermal_voltage),
                canonical_number(base.xti),
                expected_suffix
            )
        );

        // Map insertion order never matters (canonical BTreeMap order).
        let mut forward = BTreeMap::new();
        forward.insert("amod".to_string(), base);
        forward.insert(
            "zmod".to_string(),
            DiodeModel {
                emission: 1.1,
                ..base
            },
        );
        let mut reverse = BTreeMap::new();
        reverse.insert(
            "zmod".to_string(),
            DiodeModel {
                emission: 1.1,
                ..base
            },
        );
        reverse.insert("amod".to_string(), base);
        assert_eq!(identity(&forward), identity(&reverse));
        let text = diode_identity_text(&forward);
        assert!(
            text.find("amod").unwrap() < text.find("zmod").unwrap(),
            "cards fold sorted by name: {text:?}"
        );
    }

    /// The CLI/MCP extraction flow at spice level: the extracted card is
    /// folded into a clone of the built-in package (binding channel) and
    /// the same map is supplied to the diode-folding netlist entry
    /// (identity channel).
    fn diode_package_with_card(
        card: DiodeModel,
    ) -> (DeviceModelPackage, BTreeMap<String, DiodeModel>) {
        let mut models = device_model_package("open_demo_level1").unwrap();
        models
            .models
            .insert("dmod".to_string(), DeviceModel::Diode(card));
        let map = BTreeMap::from([("dmod".to_string(), card)]);
        (models, map)
    }

    fn netlist_diode_run(
        root: &Path,
        text: &str,
        card: DiodeModel,
        analysis: &Analysis,
    ) -> SimulationSummary {
        let netlist = SpiceParser::parse(text).unwrap();
        let (models, map) = diode_package_with_card(card);
        run_netlist_simulation_with_supply_verilog_a_and_device_package_and_diode_models(
            root,
            &netlist,
            "top",
            &models,
            analysis,
            AccuracyMode::Moderate,
            false,
            SolverKind::Dense,
            false,
            None,
            None,
            0.0,
            &BTreeMap::new(),
            None,
            &map,
        )
        .unwrap()
    }

    #[test]
    fn netlist_diode_is_difference_folds_run_identity_op() {
        // Two decks differing only in the diode card's saturation
        // current produce different operating-point voltages and must
        // not share a run id (persisted runs would otherwise collide
        // and mislabel). The canonical netlist text is identical for
        // both -- `.model` lines never reach it -- so only the diode
        // fold distinguishes them.
        let root = package_unique_temp();
        let text = "diode detector\n\
                    .subckt top out 0\nI1 out 0 1m\nD1 out 0 dmod\n.ends top\n";
        let card = DiodeModel::default();
        let low = netlist_diode_run(&root, text, card, &Analysis::Op);
        let low_again = netlist_diode_run(&root, text, card, &Analysis::Op);
        assert_eq!(
            low.run_id(),
            low_again.run_id(),
            "the same deck and card keep one run id"
        );
        let high_card = DiodeModel {
            saturation_current: 1e-12,
            ..card
        };
        let high = netlist_diode_run(&root, text, high_card, &Analysis::Op);
        assert_ne!(
            low.run_id(),
            high.run_id(),
            "an IS-only difference must fold into the run identity"
        );
        assert!(low.converged() && high.converged());
        let vd = |summary: &SimulationSummary| {
            summary
                .node_voltages()
                .iter()
                .find(|(node, _)| node == "out")
                .map(|(_, voltage)| *voltage)
                .expect("out voltage")
        };
        // Vt * ln(100) ~ 0.119 V separates the two operating points.
        assert!(
            vd(&high) < vd(&low) - 0.05,
            "IS=1e-12 vd {} must sit well below IS=1e-14 vd {}",
            vd(&high),
            vd(&low)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn netlist_diode_is_difference_folds_run_identity_hb() {
        // The diode fold is analysis-independent: an HB run over a deck
        // differing only in IS folds differently, exactly as OP does.
        let root = package_unique_temp();
        let text = "hb diode detector\n\
                    .subckt top in out 0\n\
                    V1 in 0 0 waveform=sine:1.4,0.05,1k,0,0\n\
                    R1 in out 1k\nD1 out 0 dmod\nR2 out 0 1k\n.ends top\n";
        let analysis = Analysis::Hb {
            period: 1e-3,
            harmonics: 10,
        };
        let low = netlist_diode_run(&root, text, DiodeModel::default(), &analysis);
        let high_card = DiodeModel {
            saturation_current: 1e-12,
            ..DiodeModel::default()
        };
        let high = netlist_diode_run(&root, text, high_card, &analysis);
        assert!(low.hb().is_some(), "low-IS run is an HB run");
        assert!(high.hb().is_some(), "high-IS run is an HB run");
        assert_ne!(
            low.run_id(),
            high.run_id(),
            "an IS-only difference must fold into the HB run identity"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    /// Audit repro package: both variants are named `custom` and differ
    /// only in the Level-1 `KP` of their single `nmos` card.
    fn custom_level1_package(kp: f64) -> DeviceModelPackage {
        DeviceModelPackage::new(
            "custom",
            false,
            vec![(
                "nmos".to_string(),
                DeviceModel::Level1(MosfetModel::nmos(0.4, kp)),
            )],
        )
        .unwrap()
    }

    #[test]
    fn netlist_same_name_packages_differing_only_in_kp_fold_run_identity_and_persist_distinctly() {
        // Two packages both named "custom" with KP 1e-3 vs 1e-5 over the
        // same deck: the package-name-only fold gave both runs one id
        // (and one persisted results directory) at different operating
        // points. The bound card content must fold instead.
        let root = package_unique_temp();
        ProjectStore::create(
            &root,
            "bound-model-identity-demo",
            icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
        )
        .unwrap();
        let text = "bound-model kp repro\n\
                    .subckt top vdd g out 0\n\
                    VDD vdd 0 1.8\n\
                    VG g 0 1.2\n\
                    M1 vdd g out 0 nmos\n\
                    R1 out 0 100k\n\
                    .ends top\n";
        let netlist = SpiceParser::parse(text).unwrap();
        let run = |kp: f64, persist: bool| {
            let models = custom_level1_package(kp);
            run_netlist_simulation(
                &root,
                &netlist,
                "top",
                &models,
                &Analysis::Op,
                AccuracyMode::Moderate,
                persist,
            )
            .unwrap()
        };
        let out = |summary: &SimulationSummary| {
            summary
                .node_voltages()
                .iter()
                .find(|(node, _)| node == "out")
                .map(|(_, voltage)| *voltage)
                .expect("out voltage")
        };
        let strong = run(1e-3, false);
        let weak = run(1e-5, false);
        let strong_again = run(1e-3, false);
        println!(
            "bound-model KP repro: kp=1e-3 run_id={} out={} ; kp=1e-5 run_id={} out={} ; \
             kp=1e-3 again run_id={} out={}",
            strong.run_id(),
            out(&strong),
            weak.run_id(),
            out(&weak),
            strong_again.run_id(),
            out(&strong_again)
        );
        assert!(strong.converged() && weak.converged());
        assert_ne!(
            strong.run_id(),
            weak.run_id(),
            "same-name packages differing only in KP must not share a run id"
        );
        assert_eq!(
            strong.run_id(),
            strong_again.run_id(),
            "the same deck and card keep one run id"
        );
        assert!(
            out(&strong) > out(&weak) + 0.05,
            "KP=1e-3 out {} must sit well above KP=1e-5 out {}",
            out(&strong),
            out(&weak)
        );
        // Persisted runs land in distinct results directories.
        let strong_persisted = run(1e-3, true);
        let weak_persisted = run(1e-5, true);
        println!(
            "bound-model KP persisted: kp=1e-3 run_id={} persisted={:?} ; kp=1e-5 run_id={} \
             persisted={:?}",
            strong_persisted.run_id(),
            strong_persisted.persisted_run(),
            weak_persisted.run_id(),
            weak_persisted.persisted_run()
        );
        assert_ne!(strong_persisted.run_id(), weak_persisted.run_id());
        for summary in [&strong_persisted, &weak_persisted] {
            let directory = results_root(&root).join(summary.run_id());
            assert!(directory.is_dir(), "persisted directory {directory:?}");
            assert_eq!(summary.persisted_run(), Some(summary.run_id()));
            let stored = ResultStore::open(&directory).unwrap();
            assert_eq!(stored.manifest().run_id, summary.run_id());
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn netlist_plain_entry_folds_diode_is_difference_from_the_bound_package() {
        // Gate 2: the plain entry (no caller diode map) must fold a
        // diode card's IS-only difference from the bound package
        // itself; same package name on both sides.
        let root = package_unique_temp();
        let text = "bound-model diode repro\n\
                    .subckt top out 0\nI1 out 0 1m\nD1 out 0 dmod\n.ends top\n";
        let netlist = SpiceParser::parse(text).unwrap();
        let run = |card: DiodeModel| {
            let models = DeviceModelPackage::new(
                "custom",
                false,
                vec![("dmod".to_string(), DeviceModel::Diode(card))],
            )
            .unwrap();
            run_netlist_simulation(
                &root,
                &netlist,
                "top",
                &models,
                &Analysis::Op,
                AccuracyMode::Moderate,
                false,
            )
            .unwrap()
        };
        let low = run(DiodeModel::default());
        let high = run(DiodeModel {
            saturation_current: 1e-12,
            ..DiodeModel::default()
        });
        let low_again = run(DiodeModel::default());
        let vd = |summary: &SimulationSummary| {
            summary
                .node_voltages()
                .iter()
                .find(|(node, _)| node == "out")
                .map(|(_, voltage)| *voltage)
                .expect("out voltage")
        };
        println!(
            "bound-model diode plain-entry repro: IS=1e-14 run_id={} out={} ; IS=1e-12 \
             run_id={} out={} ; IS=1e-14 again run_id={} out={}",
            low.run_id(),
            vd(&low),
            high.run_id(),
            vd(&high),
            low_again.run_id(),
            vd(&low_again)
        );
        assert!(low.converged() && high.converged());
        assert_ne!(
            low.run_id(),
            high.run_id(),
            "an IS-only diode difference must fold on the plain netlist entry"
        );
        assert_eq!(low.run_id(), low_again.run_id());
        assert!(
            vd(&high) < vd(&low) - 0.05,
            "IS=1e-12 vd {} must sit well below IS=1e-14 vd {}",
            vd(&high),
            vd(&low)
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn bound_model_identity_is_empty_without_foldable_elements_and_keeps_netlist_legacy_id() {
        // Gate 3: presence-keyed emptiness. The plain netlist entries
        // take `&DeviceModelPackage` (never `None`), so the legacy
        // pin is: no foldable bound element => `""` => byte-identical
        // historical run id, end-to-end on a resistor-only deck.
        assert_eq!(bound_model_identity_text(&Circuit::new()), "");
        let mut resistor_only = Circuit::new();
        let a = resistor_only.node("a");
        let ground = resistor_only.ground();
        resistor_only.resistor("R1", a, ground, 1_000.0);
        assert_eq!(bound_model_identity_text(&resistor_only), "");

        let root = package_unique_temp();
        let text = "bound-model legacy divider\n\
                    .subckt top in out 0\n\
                    V1 in 0 1.8\n\
                    R1 in out 1k\n\
                    R2 out 0 1k\n\
                    .ends top\n";
        let netlist = SpiceParser::parse(text).unwrap();
        let models = DeviceModelPackage::open_demo_level1();
        let canonical = SpiceWriter::canonical_text(&netlist).unwrap();
        let legacy_input = run_input_text(
            &canonical,
            "open_demo_level1",
            AccuracyMode::Moderate,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &Analysis::Op,
        );
        let (legacy_id, _) = run_identity("top", "op", &legacy_input);
        let summary = run_netlist_simulation(
            &root,
            &netlist,
            "top",
            &models,
            &Analysis::Op,
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!(
            "bound-model legacy pin: resistor-only netlist run_id={} legacy={}",
            summary.run_id(),
            legacy_id
        );
        assert_eq!(
            summary.run_id(),
            legacy_id,
            "no foldable elements must keep the historical run id byte-identically"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn schematic_run_bound_path_keeps_legacy_id_despite_bound_mosfet_card() {
        // Gate 4: the schematic path (`run_bound` via
        // `SimulationRequest`, exercised here through
        // `run_bound_for_test`) folds no bound-model block, even
        // when the circuit carries a MOSFET card that the netlist
        // path would fold.
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let out = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("V1", vdd, ground, 1.8);
        circuit.mosfet(
            "M1",
            vdd,
            vdd,
            out,
            ground,
            1.0,
            1.0,
            MosfetModel::nmos(0.4, 1.0e-3),
        );
        circuit.resistor("R1", out, ground, 1_000.0);
        assert!(
            !bound_model_identity_text(&circuit).is_empty(),
            "fixture must carry a foldable card (netlist path would fold it)"
        );
        assert_eq!(flicker_card_identity(&circuit, &Analysis::Op), "");
        let legacy_input = run_input_text(
            "rcsine-canonical",
            "open_demo_level1",
            AccuracyMode::Moderate,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &Analysis::Op,
        );
        let (legacy_id, _) = run_identity("rcsine", "op", &legacy_input);
        let root = package_unique_temp();
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Op,
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!(
            "bound-model schematic pin: run_bound run_id={} legacy={}",
            summary.run_id(),
            legacy_id
        );
        assert_eq!(
            summary.run_id(),
            legacy_id,
            "schematic-path identity must stay byte-identical (no bound-model fold)"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn bound_model_identity_is_order_stable_and_folds_every_card_family() {
        // Gate 5: element order never matters (sorted by element
        // name), the exact line format is pinned, and representative
        // single-field changes in each card family (Level-1 KP and
        // flicker option, BSIM4 VTH0, diode XTI) each fold.
        let build = |reverse: bool| {
            let mut circuit = Circuit::new();
            let output = circuit.node("out");
            let input = circuit.node("in");
            let ground = circuit.ground();
            let level1 = MosfetModel {
                flicker_kf: Some(4.0e-25),
                ..MosfetModel::nmos(0.4, 1.0e-3)
            };
            let bsim = icstudio_models::Bsim4Subset {
                vth0: 0.45,
                ..icstudio_models::Bsim4Subset::default()
            };
            let add_all = |circuit: &mut Circuit| {
                circuit.mosfet("M1", output, input, ground, ground, 1.0, 1.0, level1);
                circuit.bsim4_mosfet("M0", output, input, ground, ground, bsim);
                circuit.diode("D1", output, ground, DiodeModel::default());
            };
            if reverse {
                circuit.diode("D1", output, ground, DiodeModel::default());
                circuit.bsim4_mosfet("M0", output, input, ground, ground, bsim);
                circuit.mosfet("M1", output, input, ground, ground, 1.0, 1.0, level1);
            } else {
                add_all(&mut circuit);
            }
            circuit
        };
        let forward = bound_model_identity_text(&build(false));
        let reverse = bound_model_identity_text(&build(true));
        println!("bound-model fold (order-stability fixture):\n{forward}");
        assert_eq!(forward, reverse, "element order must not change the fold");
        // Sorted by element name: D1, M0, M1.
        assert!(forward.find("D1:diode").unwrap() < forward.find("M0:bsim4").unwrap());
        assert!(forward.find("M0:bsim4").unwrap() < forward.find("M1:level1").unwrap());
        // Exact pinned lines (mirrors the documented format).
        let level1 = MosfetModel {
            flicker_kf: Some(4.0e-25),
            ..MosfetModel::nmos(0.4, 1.0e-3)
        };
        let expected_level1 = format!(
            "boundModels M1:level1 kind=nmos vto={} kp={} lambda={} gamma={} phi={} \
             cox={} cgso={} cgdo={} cj={} pb={} junction_length={} kt1={} ute={} \
             flicker_kf={} flicker_af=-\n",
            canonical_number(level1.vto),
            canonical_number(level1.kp),
            canonical_number(level1.lambda),
            canonical_number(level1.gamma),
            canonical_number(level1.phi),
            canonical_number(level1.cox),
            canonical_number(level1.cgso),
            canonical_number(level1.cgdo),
            canonical_number(level1.cj),
            canonical_number(level1.pb),
            canonical_number(level1.junction_length),
            canonical_number(level1.kt1),
            canonical_number(level1.ute),
            canonical_number(4.0e-25),
        );
        assert!(forward.contains(&expected_level1), "{forward:?}");
        assert!(
            forward.contains("boundModels D1:diode is=0.00000000000001 n=1 vt=0.025852 xti=0\n"),
            "{forward:?}"
        );
        assert!(
            forward.contains("boundModels M0:bsim4 vth0=0.45 "),
            "{forward:?}"
        );
        // Single-field sensitivity in each family.
        let baseline = build(false);
        let baseline_text = bound_model_identity_text(&baseline);
        let tweaked = |mutate: &dyn Fn(&mut Element)| {
            let mut circuit = baseline.clone();
            for element in circuit.elements_mut() {
                mutate(element);
            }
            bound_model_identity_text(&circuit)
        };
        assert_ne!(
            tweaked(&|element| {
                if let Element::Mosfet { name, model, .. } = element
                    && name == "M1"
                {
                    model.kp = 2.0e-3;
                }
            }),
            baseline_text,
            "Level-1 KP must fold"
        );
        assert_ne!(
            tweaked(&|element| {
                if let Element::Mosfet { name, model, .. } = element
                    && name == "M1"
                {
                    model.flicker_kf = None;
                }
            }),
            baseline_text,
            "Level-1 flicker option presence must fold"
        );
        assert_ne!(
            tweaked(&|element| {
                if let Element::Bsim4Mosfet { name, card, .. } = element
                    && name == "M0"
                {
                    card.vth0 = 0.5;
                }
            }),
            baseline_text,
            "BSIM4 VTH0 must fold"
        );
        assert_ne!(
            tweaked(&|element| {
                if let Element::Diode { name, model, .. } = element
                    && name == "D1"
                {
                    model.xti = 2.0;
                }
            }),
            baseline_text,
            "diode XTI must fold"
        );
    }

    #[test]
    fn bound_model_identity_folds_bsim4_kind_only_for_pmos() {
        // Same numerics, different kind: NMOS lines stay byte-identical
        // to the pre-kind fold (no suffix), PMOS gains ` kind=pmos` so
        // the two no longer collide on run identity.
        let build = |kind: MosfetKind| {
            let mut circuit = Circuit::new();
            let output = circuit.node("out");
            let input = circuit.node("in");
            let ground = circuit.ground();
            circuit.bsim4_mosfet(
                "M0",
                output,
                input,
                ground,
                ground,
                icstudio_models::Bsim4Subset {
                    kind,
                    ..icstudio_models::Bsim4Subset::default()
                },
            );
            bound_model_identity_text(&circuit)
        };
        let nmos = build(MosfetKind::Nmos);
        let pmos = build(MosfetKind::Pmos);
        println!("bound-model kind fold:\nNMOS {nmos}PMOS {pmos}");
        assert!(!nmos.contains("kind="), "NMOS line unchanged: {nmos:?}");
        assert!(pmos.contains("flicker_af=- kind=pmos\n"), "{pmos:?}");
        assert_ne!(nmos, pmos, "kind must fold");
        // Stripping the suffix restores the NMOS bytes exactly.
        assert_eq!(pmos.replace(" kind=pmos", ""), nmos);
    }

    #[test]
    fn supply_volts_validate_as_a_request_only_when_a_source_is_named() {
        validate_supply(None).unwrap();
        for valid in [0.0, 0.9, -1.8] {
            validate_supply(Some(("VDD", valid))).unwrap();
        }
        for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let error = validate_supply(Some(("VDD", invalid))).unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Request, "{invalid:?}");
            assert!(
                error.message().contains("VDD") && error.message().contains("finite"),
                "invalid {invalid:?}: {}",
                error.message()
            );
        }
    }

    #[test]
    fn manifest_records_the_reference_solver() {
        let manifest = build_run_manifest("run-1", "0123", 4, "op", "deadbeef");
        assert_eq!(manifest.run_id, "run-1");
        assert_eq!(manifest.project_id, "0123");
        assert_eq!(manifest.project_revision, 4);
        assert_eq!(manifest.analysis, "op");
        assert_eq!(manifest.input_hash, "deadbeef");
        assert_eq!(manifest.solver, SOLVER);
        assert_eq!(manifest.solver_version, SOLVER_VERSION);
    }

    // --- device-package validation at the simulate entries ---

    use std::sync::atomic::{AtomicU64, Ordering};

    use icstudio_netlist::SpiceParser;
    use icstudio_pdk::{
        ParameterDef, ParameterType, PrimitiveDevice, PrimitiveDeviceKind, PrimitiveTerminal,
        Technology, default_direction,
    };
    use icstudio_schematic::Instance;

    static PACKAGE_TEMPORARY: AtomicU64 = AtomicU64::new(0);

    fn package_unique_temp() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "icstudio-package-{}-{}",
            std::process::id(),
            PACKAGE_TEMPORARY.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    /// One-device (`nmos`) package with `w` bounded to `1u..=10u`.
    fn bounded_fet_package() -> DevicePackage {
        let mut package = DevicePackage::create(
            "testpkg",
            Technology::create("testtech", 1000).unwrap(),
            false,
        )
        .unwrap();
        let terminals = ["d", "g", "s", "b"]
            .iter()
            .enumerate()
            .map(|(index, name)| PrimitiveTerminal {
                name: (*name).to_string(),
                direction: default_direction(PrimitiveDeviceKind::Nmos, index, name),
            })
            .collect();
        let device = PrimitiveDevice::new(
            "nmos",
            PrimitiveDeviceKind::Nmos,
            terminals,
            "nmos",
            BTreeMap::from([
                ("w".to_string(), "1u".to_string()),
                ("l".to_string(), "0.15u".to_string()),
            ]),
            vec![ParameterDef {
                name: "w".to_string(),
                param_type: ParameterType::Number,
                values: Vec::new(),
                min: Some("1u".to_string()),
                max: Some("10u".to_string()),
                visible: true,
            }],
        )
        .unwrap();
        package.add_device(device).unwrap();
        package
    }

    /// Stored `fetdev` cell: `M1` (`nmos`, `w = pw` resolved from the
    /// schematic parameter `pw_value`), gate pulled to ground, drain
    /// on a 1.8 V source, so the operating point always solves.
    fn fetdev_project(pw_value: &str) -> PathBuf {
        let root = package_unique_temp();
        let schematic = Schematic::new("fetdev")
            .unwrap()
            .with_port("vdd")
            .unwrap()
            .with_port("g")
            .unwrap()
            .with_parameter("pw", pw_value)
            .unwrap()
            .with_instance(
                Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                    .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive(
                    "M1",
                    DeviceKind::Mosfet,
                    nets(&["vdd", "g", "0", "0"]),
                    "nmos",
                )
                .unwrap()
                .with_parameter("w", "pw")
                .unwrap(),
            )
            .unwrap()
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["g", "0"]), "1k").unwrap(),
            )
            .unwrap();
        SchematicStore::save(&root, 0, &schematic).unwrap();
        root
    }

    fn nets(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn device_package_rejects_out_of_bounds_w_at_the_simulate_entries() {
        // `w` resolves to `99u`, above the package's `10u` bound: both
        // the run entry and the bound-circuit loader reject it by
        // name, and no run exists.
        let root = fetdev_project("99u");
        let package = bounded_fet_package();
        for error in [
            run_simulation_with_device_package(
                &root,
                &SimulationRequest::op("fetdev"),
                Some(&package),
            )
            .unwrap_err(),
            load_circuit_with_device_package(
                &root,
                "fetdev",
                DEFAULT_DEVICE_PACKAGE,
                DEFAULT_MODEL_PACKAGE,
                Some(&package),
            )
            .unwrap_err(),
        ] {
            let message = error.message();
            assert!(message.contains("'M1'"), "{message}");
            assert!(message.contains("parameter 'w'"), "{message}");
            assert!(message.contains("found '99u'"), "{message}");
            assert!(message.contains("'10u'"), "{message}");
        }
        // The legacy entry point (no package) is the historical
        // behaviour: the same stored design still runs.
        run_simulation(&root, &SimulationRequest::op("fetdev")).unwrap();
    }

    #[test]
    fn device_package_presence_keeps_the_legacy_run_identity() {
        // Validation-only: `None` and a passing `Some(package)` keep
        // the legacy run id and summary byte for byte.
        let root = fetdev_project("2u");
        let package = bounded_fet_package();
        let legacy = run_simulation(&root, &SimulationRequest::op("fetdev")).unwrap();
        let none =
            run_simulation_with_device_package(&root, &SimulationRequest::op("fetdev"), None)
                .unwrap();
        let some = run_simulation_with_device_package(
            &root,
            &SimulationRequest::op("fetdev"),
            Some(&package),
        )
        .unwrap();
        assert_eq!(none.run_id(), legacy.run_id());
        assert_eq!(none.to_json(), legacy.to_json());
        assert_eq!(some.run_id(), legacy.run_id());
        assert_eq!(some.to_json(), legacy.to_json());
    }

    #[test]
    fn netlist_device_package_rejects_out_of_bounds_w_and_keeps_identity() {
        let root = package_unique_temp();
        let package = bounded_fet_package();
        let models = DeviceModelPackage::open_demo_level1();
        let bad = SpiceParser::parse(
            "FetDev\n\
             .subckt fetdev vdd g 0\n\
             V1 vdd 0 1.8\n\
             M1 vdd g 0 0 nmos w=99u l=0.15u\n\
             R1 g 0 1k\n\
             .ends fetdev\n",
        )
        .unwrap();
        let error = run_netlist_simulation_with_device_package(
            &root,
            &bad,
            "fetdev",
            &models,
            &Analysis::Op,
            AccuracyMode::Moderate,
            false,
            Some(&package),
        )
        .unwrap_err();
        let message = error.message();
        assert!(message.contains("'M1'"), "{message}");
        assert!(message.contains("parameter 'w'"), "{message}");
        assert!(message.contains("found '99u'"), "{message}");
        assert!(message.contains("'10u'"), "{message}");
        // `None` validates nothing: the legacy entry runs the same
        // netlist.
        run_netlist_simulation(
            &root,
            &bad,
            "fetdev",
            &models,
            &Analysis::Op,
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        // In bounds, a passing package changes neither identity nor
        // summary.
        let good = SpiceParser::parse(
            "FetDev\n\
             .subckt fetdev vdd g 0\n\
             V1 vdd 0 1.8\n\
             M1 vdd g 0 0 nmos w=2u l=0.15u\n\
             R1 g 0 1k\n\
             .ends fetdev\n",
        )
        .unwrap();
        let legacy = run_netlist_simulation(
            &root,
            &good,
            "fetdev",
            &models,
            &Analysis::Op,
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        let packaged = run_netlist_simulation_with_device_package(
            &root,
            &good,
            "fetdev",
            &models,
            &Analysis::Op,
            AccuracyMode::Moderate,
            false,
            Some(&package),
        )
        .unwrap();
        assert_eq!(packaged.run_id(), legacy.run_id());
        assert_eq!(packaged.to_json(), legacy.to_json());
    }

    /// A summary skeleton for the PSS-endpoint tests: only `analysis`,
    /// `pss`, and `sweep` vary; everything else is inert.
    fn endpoint_test_summary(
        analysis: &str,
        pss: Option<PssSummary>,
        sweep: Option<SweepSummary>,
    ) -> SimulationSummary {
        SimulationSummary {
            devices: Vec::new(),
            analysis: analysis.to_string(),
            run_id: "endpoint-test".to_string(),
            persisted_run: None,
            accuracy: AccuracyMode::Moderate,
            solver: SolverKind::Dense,
            adaptive: None,
            pss,
            hb: None,
            pac: None,
            pxf: None,
            pnoise: None,
            iterations: 0,
            converged: true,
            warning: None,
            node_voltages: Vec::new(),
            dc: None,
            sweep,
            noise: None,
        }
    }

    fn endpoint_pss_block() -> PssSummary {
        PssSummary {
            period: 1e-3,
            shooting_iterations: 1,
            period_evaluations: 2,
            residual_ratio: 0.5,
        }
    }

    #[test]
    fn pss_endpoint_is_the_last_trace_point() {
        // The analytic RC-sine PSS fixture of `tests/pss.rs` at
        // `omega * tau = 1`: the exact steady state of `out` is
        // `sin(omega * t - pi/4) / sqrt(2)`, so at `t = T` (one period,
        // `omega * T = 2*pi`) it is `sin(7*pi/4) / sqrt(2) = -1/2`, and
        // the input node ends at `sin(2*pi) = 0`. The traces go through
        // `transient_summary`, exactly the `TransientSolution`
        // conversion the PSS arm of `run_bound` feeds the summary.
        let period = 1e-3;
        let steps = 200usize;
        let times: Vec<f64> = (0..=steps)
            .map(|index| period * index as f64 / steps as f64)
            .collect();
        let out: Vec<f64> = times
            .iter()
            .map(|tau| {
                (2.0 * std::f64::consts::PI * tau / period - std::f64::consts::PI / 4.0).sin()
                    / std::f64::consts::SQRT_2
            })
            .collect();
        let input: Vec<f64> = times
            .iter()
            .map(|tau| (2.0 * std::f64::consts::PI * tau / period).sin())
            .collect();
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), out.clone());
        traces.insert("in".to_string(), input);
        let sweep = transient_summary(&TransientSolution { times, traces });
        let summary = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep.clone()));

        let endpoint = pss_endpoint_node_voltage(&summary, "out").unwrap();
        assert_eq!(endpoint, *out.last().unwrap());
        assert!(
            (endpoint + 0.5).abs() <= 1e-12,
            "analytic endpoint {endpoint}"
        );
        // The bounded preview ends on the same endpoint.
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "out")
            .unwrap();
        assert_eq!(endpoint, signal.last);
        assert_eq!(endpoint, signal.preview.last().unwrap().1);
        let input_endpoint = pss_endpoint_node_voltage(&summary, "in").unwrap();
        assert!(
            input_endpoint.abs() <= 1e-12,
            "input endpoint {input_endpoint}"
        );
    }

    #[test]
    fn pss_endpoint_names_missing_sweep_missing_node_empty_and_non_finite() {
        // An operating-point summary has node voltages but no sweep and
        // no PSS block: the named no-PSS-sweep error, never a fallback
        // to the OP voltage.
        let op = endpoint_test_summary("op", None, None);
        let error = pss_endpoint_node_voltage(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "summary has no PSS sweep traces for analysis 'op'; \
             pss endpoint node voltage requires a PSS run summary"
        );

        // A sweep without a PSS block (a transient-shaped summary) is
        // not a PSS run either.
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let tran = endpoint_test_summary(
            "tran",
            None,
            Some(transient_summary(&TransientSolution { times, traces })),
        );
        let error = pss_endpoint_node_voltage(&tran, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "summary has no PSS sweep traces for analysis 'tran'; \
             pss endpoint node voltage requires a PSS run summary"
        );

        // Missing node in an otherwise valid PSS sweep.
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let pss = endpoint_test_summary(
            "pss",
            Some(endpoint_pss_block()),
            Some(transient_summary(&TransientSolution { times, traces })),
        );
        let error = pss_endpoint_node_voltage(&pss, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), "unknown node 'nope' in PSS sweep traces");

        // Empty trace for the named node.
        let empty_signal = signal_summary("out", "V", &[], &[]);
        assert_eq!(empty_signal.samples, 0);
        let sweep = SweepSummary {
            points: 0,
            sampled: 0,
            start: 0.0,
            stop: 0.0,
            truncated: false,
            signals: vec![empty_signal],
        };
        let empty = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep));
        let error = pss_endpoint_node_voltage(&empty, "out").unwrap_err();
        assert_eq!(error.message(), "PSS sweep trace for node 'out' is empty");

        // A non-finite endpoint (a failed node) is a named error, never
        // a silently returned NaN.
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, f64::NAN]);
        let failed = endpoint_test_summary(
            "pss",
            Some(endpoint_pss_block()),
            Some(transient_summary(&TransientSolution { times, traces })),
        );
        let error = pss_endpoint_node_voltage(&failed, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "PSS endpoint voltage for node 'out' is a non-finite value NaN"
        );
    }

    fn endpoint_hb_block() -> HbSummary {
        HbSummary {
            period: 1e-3,
            harmonics: 5,
            samples_per_period: 33,
            newton_iterations: 1,
            residual_ratio: 0.5,
            tail_ratio: 0.1,
        }
    }

    #[test]
    fn hb_endpoint_is_the_last_trace_point() {
        // The analytic RC-sine HB fixture (the `hb_rc_sine_circuit`
        // below): the exact steady state of `out` is
        // `sin(omega * t - pi/4) / sqrt(2)`, so at `tau = T` (one period,
        // `omega * T = 2*pi`) it is `sin(7*pi/4) / sqrt(2) = -1/2`, and
        // the input node ends at `sin(2*pi) = 0`. The traces go through
        // `transient_summary`, exactly the `TransientSolution`
        // conversion the HB arm of `run_bound` feeds the summary, over
        // the HB reconstruction grid `[0, T]`.
        let period = 1e-3;
        let steps = 200usize;
        let times: Vec<f64> = (0..=steps)
            .map(|index| period * index as f64 / steps as f64)
            .collect();
        let out: Vec<f64> = times
            .iter()
            .map(|tau| {
                (2.0 * std::f64::consts::PI * tau / period - std::f64::consts::PI / 4.0).sin()
                    / std::f64::consts::SQRT_2
            })
            .collect();
        let input: Vec<f64> = times
            .iter()
            .map(|tau| (2.0 * std::f64::consts::PI * tau / period).sin())
            .collect();
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), out.clone());
        traces.insert("in".to_string(), input);
        let sweep = transient_summary(&TransientSolution { times, traces });
        let mut summary = endpoint_test_summary("hb", None, Some(sweep.clone()));
        summary.hb = Some(endpoint_hb_block());

        let endpoint = hb_endpoint_node_voltage(&summary, "out").unwrap();
        assert_eq!(endpoint, *out.last().unwrap());
        assert!(
            (endpoint + 0.5).abs() <= 1e-12,
            "analytic endpoint {endpoint}"
        );
        // The bounded preview ends on the same endpoint.
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "out")
            .unwrap();
        assert_eq!(endpoint, signal.last);
        assert_eq!(endpoint, signal.preview.last().unwrap().1);
        let input_endpoint = hb_endpoint_node_voltage(&summary, "in").unwrap();
        assert!(
            input_endpoint.abs() <= 1e-12,
            "input endpoint {input_endpoint}"
        );
    }

    #[test]
    fn hb_endpoint_names_missing_sweep_missing_node_empty_and_non_finite() {
        // An operating-point summary has node voltages but no sweep and
        // no HB block: the named no-HB-sweep error, never a fallback
        // to the OP voltage.
        let op = endpoint_test_summary("op", None, None);
        let error = hb_endpoint_node_voltage(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "summary has no HB sweep traces for analysis 'op'; \
             hb endpoint node voltage requires an HB run summary"
        );

        // A sweep without an HB block (a transient-shaped summary) is
        // not an HB run either.
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let tran = endpoint_test_summary(
            "tran",
            None,
            Some(transient_summary(&TransientSolution { times, traces })),
        );
        let error = hb_endpoint_node_voltage(&tran, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "summary has no HB sweep traces for analysis 'tran'; \
             hb endpoint node voltage requires an HB run summary"
        );

        // A PSS summary (PSS block and sweep, but no HB block) is
        // likewise rejected by the strict HB gate, naming `pss`.
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let pss = endpoint_test_summary(
            "pss",
            Some(endpoint_pss_block()),
            Some(transient_summary(&TransientSolution { times, traces })),
        );
        let error = hb_endpoint_node_voltage(&pss, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "summary has no HB sweep traces for analysis 'pss'; \
             hb endpoint node voltage requires an HB run summary"
        );

        // Missing node in an otherwise valid HB sweep.
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let mut hb = endpoint_test_summary(
            "hb",
            None,
            Some(transient_summary(&TransientSolution { times, traces })),
        );
        hb.hb = Some(endpoint_hb_block());
        let error = hb_endpoint_node_voltage(&hb, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), "unknown node 'nope' in HB sweep traces");

        // Empty trace for the named node.
        let empty_signal = signal_summary("out", "V", &[], &[]);
        assert_eq!(empty_signal.samples, 0);
        let sweep = SweepSummary {
            points: 0,
            sampled: 0,
            start: 0.0,
            stop: 0.0,
            truncated: false,
            signals: vec![empty_signal],
        };
        let mut empty = endpoint_test_summary("hb", None, Some(sweep));
        empty.hb = Some(endpoint_hb_block());
        let error = hb_endpoint_node_voltage(&empty, "out").unwrap_err();
        assert_eq!(error.message(), "HB sweep trace for node 'out' is empty");

        // A non-finite endpoint (a failed node) is a named error, never
        // a silently returned NaN.
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, f64::NAN]);
        let mut failed = endpoint_test_summary(
            "hb",
            None,
            Some(transient_summary(&TransientSolution { times, traces })),
        );
        failed.hb = Some(endpoint_hb_block());
        let error = hb_endpoint_node_voltage(&failed, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "HB endpoint voltage for node 'out' is a non-finite value NaN"
        );
    }

    fn dc_endpoint_test_summary(
        outputs: Vec<SignalSummary>,
        points: usize,
        final_value: f64,
    ) -> SimulationSummary {
        let mut summary = endpoint_test_summary("dc", None, None);
        summary.dc = Some(DcSummary {
            points,
            source: "V1".to_string(),
            swept_node: "in".to_string(),
            minimum: 0.0,
            maximum: final_value,
            final_value,
            outputs,
        });
        summary
    }

    #[test]
    fn dc_endpoint_is_the_last_trace_point_via_run_bound() {
        // A resistor divider swept at V1: `out` is `Vin / 2` (up to the
        // 1e-12 S gmin shunt), so at `dcStop = 2` the analytic endpoint
        // is 1 and the swept node `in` ends at 2. The summary goes
        // through the DC arm of `run_bound`, whose shape is a DcSummary
        // with `outputs` and no SweepSummary at all.
        let root = package_unique_temp();
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("V1", input, ground, 0.0);
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.resistor("R2", output, ground, 1_000.0);
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Dc {
                source: "V1".to_string(),
                start: 0.0,
                stop: 2.0,
                step: 0.5,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("dc summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "dc");
        assert!(summary.sweep().is_none(), "DC summaries carry no sweep");
        assert!(summary.pss().is_none());
        assert!(summary.hb().is_none());
        let dc = summary.dc().expect("dc block");
        assert_eq!(dc.points, 5);
        assert_eq!(dc.source, "V1");
        assert_eq!(dc.swept_node, "in");

        let endpoint = dc_endpoint_node_voltage(&summary, "out").unwrap();
        let signal = dc
            .outputs
            .iter()
            .find(|signal| signal.name == "out")
            .expect("out output");
        assert_eq!(endpoint, signal.last);
        assert_eq!(endpoint, signal.preview.last().unwrap().1);
        assert!(
            (endpoint - 1.0).abs() <= 1e-7,
            "analytic endpoint at dcStop {endpoint}"
        );

        // The swept node is not in `outputs`; its endpoint is the DC
        // block's final (last sweep sample) value.
        assert!(
            dc.outputs.iter().all(|signal| signal.name != "in"),
            "swept node must not be duplicated in outputs"
        );
        let swept_endpoint = dc_endpoint_node_voltage(&summary, "in").unwrap();
        assert_eq!(swept_endpoint, dc.final_value);
        assert!(
            (swept_endpoint - 2.0).abs() <= 1e-7,
            "swept endpoint at dcStop {swept_endpoint}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn dc_endpoint_names_missing_sweep_missing_node_empty_and_non_finite() {
        // An operating-point summary has node voltages but no DC block:
        // the named no-DC-sweep error, never a fallback to the OP voltage.
        let op = endpoint_test_summary("op", None, None);
        let error = dc_endpoint_node_voltage(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "summary has no DC sweep traces for analysis 'op'; \
             dc endpoint node voltage requires a DC run summary"
        );

        // A sweep summary without a DC block (tran / PSS / HB shapes) is
        // not a DC run either, however similar its traces look.
        let times = vec![0.0, 1.0];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let tran = endpoint_test_summary("tran", None, Some(sweep()));
        let error = dc_endpoint_node_voltage(&tran, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "summary has no DC sweep traces for analysis 'tran'; \
             dc endpoint node voltage requires a DC run summary"
        );
        let pss = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep()));
        let error = dc_endpoint_node_voltage(&pss, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "summary has no DC sweep traces for analysis 'pss'; \
             dc endpoint node voltage requires a DC run summary"
        );
        let mut hb = endpoint_test_summary("hb", None, Some(sweep()));
        hb.hb = Some(endpoint_hb_block());
        let error = dc_endpoint_node_voltage(&hb, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "summary has no DC sweep traces for analysis 'hb'; \
             dc endpoint node voltage requires a DC run summary"
        );

        // Missing node in an otherwise valid DC summary.
        let valid = dc_endpoint_test_summary(
            vec![signal_summary(
                "out",
                "V",
                &[0.0, 1.0, 2.0],
                &[0.0, 0.5, 1.0],
            )],
            3,
            2.0,
        );
        assert_eq!(dc_endpoint_node_voltage(&valid, "out").unwrap(), 1.0);
        assert_eq!(dc_endpoint_node_voltage(&valid, "in").unwrap(), 2.0);
        let error = dc_endpoint_node_voltage(&valid, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), "unknown node 'nope' in DC sweep traces");

        // Empty trace for the named (non-swept) node.
        let empty = dc_endpoint_test_summary(vec![signal_summary("out", "V", &[], &[])], 0, 0.0);
        let error = dc_endpoint_node_voltage(&empty, "out").unwrap_err();
        assert_eq!(error.message(), "DC sweep trace for node 'out' is empty");

        // Empty DC sweep for the swept node.
        let empty_swept = dc_endpoint_test_summary(Vec::new(), 0, 0.0);
        let error = dc_endpoint_node_voltage(&empty_swept, "in").unwrap_err();
        assert_eq!(error.message(), "DC sweep trace for node 'in' is empty");

        // A non-finite endpoint is a named error, never a silent NaN:
        // for an output node and for the swept node alike.
        let failed = dc_endpoint_test_summary(
            vec![signal_summary("out", "V", &[0.0, 1.0], &[0.0, f64::NAN])],
            2,
            1.0,
        );
        let error = dc_endpoint_node_voltage(&failed, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "DC endpoint voltage for node 'out' is a non-finite value NaN"
        );
        let failed_swept = dc_endpoint_test_summary(Vec::new(), 2, f64::NAN);
        let error = dc_endpoint_node_voltage(&failed_swept, "in").unwrap_err();
        assert_eq!(
            error.message(),
            "DC endpoint voltage for node 'in' is a non-finite value NaN"
        );
    }

    #[test]
    fn tran_endpoint_is_the_last_trace_point_via_run_bound() {
        // An RC step through `run_bound`'s Tran arm: R = 1 k, C = 1 uF
        // (tau = 1 ms), a unit pulse delayed by 10 steps so the operating
        // point starts uncharged, then held at 1 V. Fixed-step backward
        // Euler with h = tau/100 (h/tau = 0.01) gives the scalar recurrence
        // `v <- (v + h/tau) / (1 + h/tau)` on every step whose end stamps
        // the pulsed value (101 such steps: step ends from the delay at
        // step 10 through step 110), i.e. the closed form
        // `1 - (1 + h/tau)^-101`. Ignoring gmin (1e-12 S against the
        // 1e-3 S resistor conductance, a ~1e-9 relative perturbation) and
        // the moderate Newton tolerance (`1e-9 + 1e-6 * |v|`, ~1e-6 V at
        // these voltages, on a linear solve), the derived band is 1e-5 V.
        const BAND: f64 = 1.0e-5;
        let root = package_unique_temp();
        let tau = 1e-3;
        let time_step = 1e-5;
        let delay = 1e-4;
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, delay, 0.0, 1.0, 0.0);
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.capacitor("C1", output, ground, 1.0e-6);
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Tran {
                time_step,
                stop_time: 1.1e-3,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("tran summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "tran");
        assert!(summary.pss().is_none());
        assert!(summary.hb().is_none());
        assert!(summary.dc().is_none());
        assert!(summary.adaptive().is_none(), "fixed-step run");
        let sweep = summary.sweep().expect("tran sweep");

        let endpoint = tran_endpoint_node_voltage(&summary, "out").unwrap();
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "out")
            .expect("out signal");
        assert_eq!(endpoint, signal.last);
        assert_eq!(endpoint, signal.preview.last().unwrap().1);
        assert_eq!(signal.preview.last().unwrap().0, 1.1e-3);
        let expected_be = 1.0 - (1.0 + time_step / tau).powi(-101);
        println!("tran endpoint {endpoint}, backward-Euler expected {expected_be}");
        assert!(
            (endpoint - expected_be).abs() <= BAND,
            "backward-Euler endpoint {endpoint} vs {expected_be}"
        );
        // The driven node ends at the pulsed value.
        let input_endpoint = tran_endpoint_node_voltage(&summary, "in").unwrap();
        assert!(
            (input_endpoint - 1.0).abs() <= 1e-9,
            "input endpoint {input_endpoint}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tran_endpoint_names_missing_sweep_missing_node_empty_and_non_finite() {
        // An operating-point summary has node voltages but no sweep:
        // the named no-tran-sweep error, never a fallback to the OP
        // voltage.
        let op = endpoint_test_summary("op", None, None);
        let error = tran_endpoint_node_voltage(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "summary has no tran sweep traces for analysis 'op'; \
             tran endpoint node voltage requires a tran run summary"
        );

        // A tran-named summary with no sweep at all is likewise refused.
        let tran_no_sweep = endpoint_test_summary("tran", None, None);
        let error = tran_endpoint_node_voltage(&tran_no_sweep, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "summary has no tran sweep traces for analysis 'tran'; \
             tran endpoint node voltage requires a tran run summary"
        );

        // DC, PSS, and HB summaries are not tran runs however similar
        // their traces look: the strict analysis-name gate refuses
        // each by name, PSS/HB sweeps included.
        let times = vec![0.0, 1.0];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let dc = dc_endpoint_test_summary(
            vec![signal_summary("out", "V", &[0.0, 1.0], &[0.0, 1.0])],
            2,
            1.0,
        );
        let error = tran_endpoint_node_voltage(&dc, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "summary has no tran sweep traces for analysis 'dc'; \
             tran endpoint node voltage requires a tran run summary"
        );
        let pss = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep()));
        let error = tran_endpoint_node_voltage(&pss, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "summary has no tran sweep traces for analysis 'pss'; \
             tran endpoint node voltage requires a tran run summary"
        );
        let mut hb = endpoint_test_summary("hb", None, Some(sweep()));
        hb.hb = Some(endpoint_hb_block());
        let error = tran_endpoint_node_voltage(&hb, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "summary has no tran sweep traces for analysis 'hb'; \
             tran endpoint node voltage requires a tran run summary"
        );

        // Missing node in an otherwise valid tran sweep.
        let tran = endpoint_test_summary("tran", None, Some(sweep()));
        assert_eq!(tran_endpoint_node_voltage(&tran, "out").unwrap(), 1.0);
        let error = tran_endpoint_node_voltage(&tran, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), "unknown node 'nope' in tran sweep traces");

        // Empty trace for the named node.
        let empty_signal = signal_summary("out", "V", &[], &[]);
        assert_eq!(empty_signal.samples, 0);
        let sweep = SweepSummary {
            points: 0,
            sampled: 0,
            start: 0.0,
            stop: 0.0,
            truncated: false,
            signals: vec![empty_signal],
        };
        let empty = endpoint_test_summary("tran", None, Some(sweep));
        let error = tran_endpoint_node_voltage(&empty, "out").unwrap_err();
        assert_eq!(error.message(), "tran sweep trace for node 'out' is empty");

        // A non-finite endpoint is a named error, never a silent NaN.
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, f64::NAN]);
        let failed = endpoint_test_summary(
            "tran",
            None,
            Some(transient_summary(&TransientSolution { times, traces })),
        );
        let error = tran_endpoint_node_voltage(&failed, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "tran endpoint voltage for node 'out' is a non-finite value NaN"
        );
    }

    #[test]
    fn ac_node_magnitude_is_the_single_frequency_point_via_run_bound() {
        // An RC low-pass through `run_bound`'s Ac arm as a
        // single-frequency measure run: R = 1 k, C = 1 uF (tau = 1 ms,
        // fc = 159.15... Hz), driven by a unit AC phasor, swept at
        // exactly `2 * fc` as start == stop with one point. The analytic
        // magnitude is `1 / sqrt(1 + (f/fc)^2) = 1/sqrt(5)`. The
        // 1e-12 S gmin shunt perturbs this by ~1e-9 relative and the
        // linear solve is exact at these tolerances, so the derived
        // band is 1e-6 absolute (the `tests/analog.rs` AC tolerance).
        const BAND: f64 = 1.0e-6;
        let root = package_unique_temp();
        let cutoff = 1.0 / (2.0 * std::f64::consts::PI * 1e-3);
        let frequency = 2.0 * cutoff;
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source_ac("V1", input, ground, 0.0, crate::Complex::real(1.0));
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.capacitor("C1", output, ground, 1.0e-6);
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Ac {
                start_frequency: frequency,
                stop_frequency: frequency,
                points: 1,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("ac summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "ac");
        assert!(summary.dc().is_none());
        let sweep = summary.sweep().expect("ac sweep");
        assert_eq!(sweep.points, 1, "single-frequency run");
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "out|mag|")
            .expect("out magnitude signal");
        assert_eq!(signal.samples, 1);
        assert_eq!(signal.preview, vec![(frequency, signal.last)]);

        let magnitude = ac_node_magnitude(&summary, "out").unwrap();
        assert_eq!(magnitude, signal.last);
        let expected = 1.0 / (1.0 + (frequency / cutoff).powi(2)).sqrt();
        println!("ac magnitude {magnitude}, analytic expected {expected}");
        assert!(
            (magnitude - expected).abs() <= BAND,
            "analytic magnitude at acFreq {magnitude} vs {expected}"
        );
        // The driven node is a unit phasor: magnitude 1 at any frequency.
        let input_magnitude = ac_node_magnitude(&summary, "in").unwrap();
        assert!(
            (input_magnitude - 1.0).abs() <= BAND,
            "input magnitude {input_magnitude}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ac_node_magnitude_names_missing_sweep_missing_node_empty_multi_point_and_non_finite() {
        const NO_AC: &str = "summary has no AC sweep traces for analysis";
        // An operating-point summary has node voltages but no sweep:
        // the named no-AC-sweep error, never a fallback to the OP
        // voltage.
        let op = endpoint_test_summary("op", None, None);
        let error = ac_node_magnitude(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            format!("{NO_AC} 'op'; ac node magnitude requires an AC run summary")
        );

        // An ac-named summary with no sweep at all is likewise refused.
        let ac_no_sweep = endpoint_test_summary("ac", None, None);
        let error = ac_node_magnitude(&ac_no_sweep, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_AC} 'ac'; ac node magnitude requires an AC run summary")
        );

        // DC, tran, PSS, and HB summaries are not AC runs however
        // similar their traces look: the strict analysis-name gate
        // refuses each by name, PSS/HB/tran sweeps included.
        let times = vec![0.0, 1.0];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let dc = dc_endpoint_test_summary(
            vec![signal_summary("out", "V", &[0.0, 1.0], &[0.0, 1.0])],
            2,
            1.0,
        );
        let error = ac_node_magnitude(&dc, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_AC} 'dc'; ac node magnitude requires an AC run summary")
        );
        let tran = endpoint_test_summary("tran", None, Some(sweep()));
        let error = ac_node_magnitude(&tran, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            format!("{NO_AC} 'tran'; ac node magnitude requires an AC run summary")
        );
        let pss = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep()));
        let error = ac_node_magnitude(&pss, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_AC} 'pss'; ac node magnitude requires an AC run summary")
        );
        let mut hb = endpoint_test_summary("hb", None, Some(sweep()));
        hb.hb = Some(endpoint_hb_block());
        let error = ac_node_magnitude(&hb, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_AC} 'hb'; ac node magnitude requires an AC run summary")
        );

        // A valid single-point AC sweep: the one magnitude sample.
        let valid_signal = signal_summary("out|mag|", "V", &[1_000.0], &[0.5]);
        let valid_sweep = SweepSummary {
            points: 1,
            sampled: 1,
            start: 1_000.0,
            stop: 1_000.0,
            truncated: false,
            signals: vec![valid_signal],
        };
        let valid = endpoint_test_summary("ac", None, Some(valid_sweep));
        assert_eq!(ac_node_magnitude(&valid, "out").unwrap(), 0.5);

        // Missing node in an otherwise valid AC sweep: the refusal
        // names the expected `<node>|mag|` magnitude lookup.
        let error = ac_node_magnitude(&valid, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "unknown node 'nope' in AC sweep traces \
             (expected magnitude signal 'nope|mag|')"
        );

        // A plainly named trace is not a magnitude signal: only
        // `<node>|mag|` counts, so a tran-shaped `out` trace under an
        // ac analysis name is still the named unknown-node refusal.
        let plain = endpoint_test_summary("ac", None, Some(sweep()));
        let error = ac_node_magnitude(&plain, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "unknown node 'out' in AC sweep traces \
             (expected magnitude signal 'out|mag|')"
        );

        // Empty trace for the named node.
        let empty_signal = signal_summary("out|mag|", "V", &[], &[]);
        assert_eq!(empty_signal.samples, 0);
        let empty_sweep = SweepSummary {
            points: 0,
            sampled: 0,
            start: 0.0,
            stop: 0.0,
            truncated: false,
            signals: vec![empty_signal],
        };
        let empty = endpoint_test_summary("ac", None, Some(empty_sweep));
        let error = ac_node_magnitude(&empty, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "AC magnitude trace for node 'out' ('out|mag|') is empty"
        );

        // A multi-point magnitude trace (a real swept Ac run) is the
        // named multi-point refusal: the helper invents no selection
        // or interpolation among swept frequencies.
        let multi_signal = signal_summary(
            "out|mag|",
            "V",
            &[100.0, 1_000.0, 10_000.0],
            &[0.9, 0.5, 0.1],
        );
        assert_eq!(multi_signal.samples, 3);
        let multi_sweep = SweepSummary {
            points: 3,
            sampled: 3,
            start: 100.0,
            stop: 10_000.0,
            truncated: false,
            signals: vec![multi_signal],
        };
        let multi = endpoint_test_summary("ac", None, Some(multi_sweep));
        let error = ac_node_magnitude(&multi, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "AC magnitude trace for node 'out' ('out|mag|') has 3 points; \
             ac node magnitude measure supports only single-frequency summaries \
             (exactly one point)"
        );

        // A non-finite magnitude is a named error, never a silently
        // returned NaN.
        let failed_signal = signal_summary("out|mag|", "V", &[1_000.0], &[f64::NAN]);
        let failed_sweep = SweepSummary {
            points: 1,
            sampled: 1,
            start: 1_000.0,
            stop: 1_000.0,
            truncated: false,
            signals: vec![failed_signal],
        };
        let failed = endpoint_test_summary("ac", None, Some(failed_sweep));
        let error = ac_node_magnitude(&failed, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "AC magnitude for node 'out' is a non-finite value NaN"
        );
    }

    fn endpoint_noise_block() -> NoiseSummary {
        NoiseSummary {
            output_node: "out".to_string(),
            input_source: "VIN".to_string(),
            integrated_output_variance: 0.0,
            integrated_input_variance: 0.0,
        }
    }

    #[test]
    fn noise_node_density_is_the_single_frequency_point_via_run_bound() {
        // The resistor-divider fixture of `tests/noise.rs`
        // (`resistor_noise_matches_johnson_nyquist`): VIN at `in`,
        // R1 = 1 k from `in` to `out`, R2 = 1 k from `out` to ground.
        // The core stores the output noise PSD, so the analytic stored
        // value at `out` is the Johnson-Nyquist PSD of the parallel
        // combination, `4 k T (R1||R2)` in V^2/Hz; the helper's measure
        // value is its square root in V/sqrt(Hz). Through `run_bound`'s
        // Noise arm as a single-frequency measure run at 1000 Hz
        // (start == stop, one point). The relative band is the 1e-3
        // the core noise test uses for this circuit's PSD (the gmin
        // shunt perturbs it by far less).
        const BAND: f64 = 1.0e-3;
        let root = package_unique_temp();
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source_ac("VIN", input, ground, 0.0, crate::Complex::real(1.0));
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.resistor("R2", output, ground, 1_000.0);
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Noise {
                start_frequency: 1_000.0,
                stop_frequency: 1_000.0,
                points: 1,
                output_node: Some("out".to_string()),
                input_source: Some("VIN".to_string()),
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("noise summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "noise");
        let block = summary.noise().expect("noise block");
        assert_eq!(block.output_node, "out");
        assert_eq!(block.input_source, "VIN");
        let sweep = summary.sweep().expect("noise sweep");
        assert_eq!(sweep.points, 1, "single-frequency run");
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "outputDensity")
            .expect("output density signal");
        assert_eq!(signal.unit, "V^2/Hz");
        assert_eq!(signal.samples, 1);
        assert_eq!(signal.preview, vec![(1_000.0, signal.last)]);

        let density = noise_node_density(&summary, "out").unwrap();
        assert_eq!(density, signal.last.sqrt());
        let expected_psd = 4.0
            * icstudio_models::BOLTZMANN_CONSTANT
            * icstudio_models::NOMINAL_TEMPERATURE_K
            * 500.0;
        let expected = expected_psd.sqrt();
        println!("noise density {density}, analytic expected {expected}");
        assert!(
            (density - expected).abs() / expected <= BAND,
            "analytic density at noiseFreq {density} vs {expected}"
        );
        // A node the noise run did not measure at is unknown here,
        // even though it is a circuit node with an operating point.
        let error = noise_node_density(&summary, "in").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "unknown node 'in' in noise sweep traces \
             (expected output node 'out' with density signal 'outputDensity')"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn noise_node_density_names_missing_sweep_missing_node_empty_multi_point_and_non_finite() {
        const NO_NOISE: &str = "summary has no noise sweep traces for analysis";
        const UNKNOWN_NOPE: &str = "unknown node 'nope' in noise sweep traces \
             (expected output node 'out' with density signal 'outputDensity')";
        // An operating-point summary has node voltages but no sweep
        // and no noise block: the named no-noise-sweep error, never a
        // fallback to the OP voltage or to an integrated variance.
        let op = endpoint_test_summary("op", None, None);
        let error = noise_node_density(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            format!("{NO_NOISE} 'op'; noise node density requires a noise run summary")
        );

        // AC, tran, PSS, HB, and DC summaries are not noise runs
        // however similar their traces look: the strict noise-block
        // gate refuses each by name, sweeps included.
        let ac_signal = signal_summary("out|mag|", "V", &[1_000.0], &[0.5]);
        let ac_sweep = SweepSummary {
            points: 1,
            sampled: 1,
            start: 1_000.0,
            stop: 1_000.0,
            truncated: false,
            signals: vec![ac_signal],
        };
        let ac = endpoint_test_summary("ac", None, Some(ac_sweep));
        let error = noise_node_density(&ac, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_NOISE} 'ac'; noise node density requires a noise run summary")
        );
        let times = vec![0.0, 1.0];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let tran = endpoint_test_summary("tran", None, Some(sweep()));
        let error = noise_node_density(&tran, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_NOISE} 'tran'; noise node density requires a noise run summary")
        );
        let pss = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep()));
        let error = noise_node_density(&pss, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_NOISE} 'pss'; noise node density requires a noise run summary")
        );
        let mut hb = endpoint_test_summary("hb", None, Some(sweep()));
        hb.hb = Some(endpoint_hb_block());
        let error = noise_node_density(&hb, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_NOISE} 'hb'; noise node density requires a noise run summary")
        );
        let dc = dc_endpoint_test_summary(
            vec![signal_summary("out", "V", &[0.0, 1.0], &[0.0, 1.0])],
            2,
            1.0,
        );
        let error = noise_node_density(&dc, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_NOISE} 'dc'; noise node density requires a noise run summary")
        );

        // A noise-named summary with neither block nor sweep, and one
        // with a block but no sweep, are likewise refused.
        let bare = endpoint_test_summary("noise", None, None);
        let error = noise_node_density(&bare, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_NOISE} 'noise'; noise node density requires a noise run summary")
        );
        let mut block_only = endpoint_test_summary("noise", None, None);
        block_only.noise = Some(endpoint_noise_block());
        let error = noise_node_density(&block_only, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_NOISE} 'noise'; noise node density requires a noise run summary")
        );

        // A valid single-point noise sweep: the stored PSD is 4.0
        // V^2/Hz, so the density measure value is sqrt(4.0) = 2.0
        // V/sqrt(Hz) -- the conversion, not the stored PSD itself.
        let valid_signal = signal_summary("outputDensity", "V^2/Hz", &[1_000.0], &[4.0]);
        let valid_sweep = SweepSummary {
            points: 1,
            sampled: 1,
            start: 1_000.0,
            stop: 1_000.0,
            truncated: false,
            signals: vec![valid_signal],
        };
        let mut valid = endpoint_test_summary("noise", None, Some(valid_sweep));
        valid.noise = Some(endpoint_noise_block());
        assert_eq!(noise_node_density(&valid, "out").unwrap(), 2.0);

        // Missing node: any node other than the block's output node
        // is unknown, including one named in a plain trace.
        let error = noise_node_density(&valid, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), UNKNOWN_NOPE);

        // A sweep carrying no `outputDensity` signal (here only the
        // input-referred trace) is the same named unknown-node
        // refusal: the density signal is the only read, never the
        // input-referred one.
        let referred_signal = signal_summary("inputReferred", "V^2/Hz", &[1_000.0], &[4.0]);
        let referred_sweep = SweepSummary {
            points: 1,
            sampled: 1,
            start: 1_000.0,
            stop: 1_000.0,
            truncated: false,
            signals: vec![referred_signal],
        };
        let mut no_density = endpoint_test_summary("noise", None, Some(referred_sweep));
        no_density.noise = Some(endpoint_noise_block());
        let error = noise_node_density(&no_density, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "unknown node 'out' in noise sweep traces \
             (expected output node 'out' with density signal 'outputDensity')"
        );

        // Empty trace for the output node.
        let empty_signal = signal_summary("outputDensity", "V^2/Hz", &[], &[]);
        assert_eq!(empty_signal.samples, 0);
        let empty_sweep = SweepSummary {
            points: 0,
            sampled: 0,
            start: 0.0,
            stop: 0.0,
            truncated: false,
            signals: vec![empty_signal],
        };
        let mut empty = endpoint_test_summary("noise", None, Some(empty_sweep));
        empty.noise = Some(endpoint_noise_block());
        let error = noise_node_density(&empty, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "noise density trace for node 'out' ('outputDensity') is empty"
        );

        // A multi-point density trace (a real swept Noise run) is the
        // named multi-point refusal: the helper invents no selection
        // or interpolation among swept frequencies.
        let multi_signal = signal_summary(
            "outputDensity",
            "V^2/Hz",
            &[100.0, 1_000.0, 10_000.0],
            &[9.0, 4.0, 1.0],
        );
        assert_eq!(multi_signal.samples, 3);
        let multi_sweep = SweepSummary {
            points: 3,
            sampled: 3,
            start: 100.0,
            stop: 10_000.0,
            truncated: false,
            signals: vec![multi_signal],
        };
        let mut multi = endpoint_test_summary("noise", None, Some(multi_sweep));
        multi.noise = Some(endpoint_noise_block());
        let error = noise_node_density(&multi, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "noise density trace for node 'out' ('outputDensity') has 3 points; \
             noise node density measure supports only single-frequency summaries \
             (exactly one point)"
        );

        // A non-finite stored PSD (and a negative one, whose square
        // root is not finite) is a named error, never a silently
        // returned NaN.
        for stored in [f64::NAN, -1.0] {
            let failed_signal = signal_summary("outputDensity", "V^2/Hz", &[1_000.0], &[stored]);
            let failed_sweep = SweepSummary {
                points: 1,
                sampled: 1,
                start: 1_000.0,
                stop: 1_000.0,
                truncated: false,
                signals: vec![failed_signal],
            };
            let mut failed = endpoint_test_summary("noise", None, Some(failed_sweep));
            failed.noise = Some(endpoint_noise_block());
            let error = noise_node_density(&failed, "out").unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime);
            assert_eq!(
                error.message(),
                "noise density for node 'out' is a non-finite value NaN"
            );
        }
    }

    #[test]
    fn pnoise_node_density_is_the_single_frequency_point_via_run_bound() {
        // The LTI resistive PNoise fixture (`pnoise_resistive_circuit`):
        // `R1 = R2 = 1 k` on a 1 kHz LO, so the analytic output PSD at
        // `out` is `4 k T (R1||R2)` at every frequency. Through
        // `run_bound`'s Pnoise arm as a single-frequency measure run
        // (start == stop == 1700 Hz, one point -- clear of the
        // DC crossings at 0/1000/2000 Hz for `f0 = 1000` Hz, `H = 2`).
        // Band: the landed PNoise resistive derivation (the `1e-12` S
        // gmin shunt perturbs the PSD by ~2e-9 relative) asserts the
        // PSD against analytic within a relative 5e-9; the density is
        // its square root, so the same 5e-9 relative band holds with
        // margin on the root.
        const BAND: f64 = 5.0e-9;
        let root = package_unique_temp();
        let (circuit, period) = pnoise_resistive_circuit();
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pnoise {
                period,
                harmonics: 2,
                output_node: "out".to_string(),
                start_frequency: 1_700.0,
                stop_frequency: 1_700.0,
                points: 1,
                trajectory_steps: 0,
                input_source: None,
                conversion_sideband: 0,
                autonomous: false,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("pnoise density summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "pnoise");
        let block = summary.pnoise().expect("pnoise block");
        assert_eq!(block.output_node, "out");
        assert_eq!(block.points, 1, "single-frequency run");
        let sweep = summary.sweep().expect("pnoise sweep");
        assert_eq!(sweep.points, 1, "single-frequency run");
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "outputDensity")
            .expect("output density signal");
        assert_eq!(signal.unit, "V^2/Hz");
        assert_eq!(signal.samples, 1);
        assert_eq!(signal.preview, vec![(1_700.0, signal.last)]);

        let density = pnoise_node_density(&summary, "out").unwrap();
        assert_eq!(density, signal.last.sqrt());
        assert_eq!(density, signal.first.sqrt());
        let r_th = 1_000.0 * 1_000.0 / 2_000.0;
        let expected_psd = 4.0
            * icstudio_models::BOLTZMANN_CONSTANT
            * icstudio_models::NOMINAL_TEMPERATURE_K
            * r_th;
        let expected = expected_psd.sqrt();
        println!("pnoise density {density}, analytic expected {expected}");
        assert!(
            (density - expected).abs() / expected <= BAND,
            "analytic density at pnoiseFreq {density} vs {expected}"
        );
        assert!(
            (signal.last - expected_psd).abs() / expected_psd <= BAND,
            "analytic PSD at pnoiseFreq {} vs {expected_psd}",
            signal.last
        );
        // A node the PNoise run did not measure at is unknown here,
        // even though it is a circuit node on the trajectory.
        let error = pnoise_node_density(&summary, "lo").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "unknown node 'lo' in PNoise sweep traces \
             (expected output node 'out' with density signal 'outputDensity')"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pnoise_node_density_names_missing_sweep_missing_node_empty_multi_point_and_non_finite() {
        const NO_PNOISE: &str = "summary has no PNoise sweep traces for analysis";
        const REQUIRES: &str = "pnoise node density requires a PNoise run summary";
        const UNKNOWN_NOPE: &str = "unknown node 'nope' in PNoise sweep traces \
             (expected output node 'out' with density signal 'outputDensity')";
        let density_sweep = |values: &[f64]| {
            let axis: Vec<f64> = values
                .iter()
                .enumerate()
                .map(|(i, _)| 100.0 * (i as f64 + 1.0))
                .collect();
            SweepSummary {
                points: values.len(),
                sampled: values.len(),
                start: axis.first().copied().unwrap_or(0.0),
                stop: axis.last().copied().unwrap_or(0.0),
                truncated: false,
                signals: vec![signal_summary("outputDensity", "V^2/Hz", &axis, values)],
            }
        };
        let pnoise_summary = |sweep: Option<SweepSummary>| {
            let mut summary = endpoint_test_summary("pnoise", None, sweep);
            summary.pnoise = Some(endpoint_pnoise_block());
            summary
        };
        // An operating-point summary: the named no-PNoise error.
        let op = endpoint_test_summary("op", None, None);
        let error = pnoise_node_density(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), format!("{NO_PNOISE} 'op'; {REQUIRES}"));
        // OP/noise/AC/PAC summaries are not PNoise runs however
        // similar their traces look: the strict PNoise-block gate
        // refuses each by name, sweeps (and an ordinary noise
        // `outputDensity` signal, or a PAC block) included.
        let mut noise = endpoint_test_summary("noise", None, Some(density_sweep(&[4.0])));
        noise.noise = Some(endpoint_noise_block());
        let error = pnoise_node_density(&noise, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PNOISE} 'noise'; {REQUIRES}"));
        let ac_signal = signal_summary("out|mag|", "V", &[1_000.0], &[0.5]);
        let ac_sweep = SweepSummary {
            points: 1,
            sampled: 1,
            start: 1_000.0,
            stop: 1_000.0,
            truncated: false,
            signals: vec![ac_signal],
        };
        let ac = endpoint_test_summary("ac", None, Some(ac_sweep));
        let error = pnoise_node_density(&ac, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PNOISE} 'ac'; {REQUIRES}"));
        let mut pac = endpoint_test_summary("pac", None, Some(density_sweep(&[4.0])));
        pac.pac = Some(endpoint_pac_block());
        let error = pnoise_node_density(&pac, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PNOISE} 'pac'; {REQUIRES}"));
        // A PNoise-named summary with neither block nor sweep, one
        // with a block but no sweep, and one with a sweep but no
        // block are likewise refused.
        let bare = endpoint_test_summary("pnoise", None, None);
        let error = pnoise_node_density(&bare, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PNOISE} 'pnoise'; {REQUIRES}"));
        let block_only = pnoise_summary(None);
        let error = pnoise_node_density(&block_only, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PNOISE} 'pnoise'; {REQUIRES}"));
        let sweep_only = endpoint_test_summary("pnoise", None, Some(density_sweep(&[4.0])));
        let error = pnoise_node_density(&sweep_only, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PNOISE} 'pnoise'; {REQUIRES}"));
        // A valid single-point PNoise sweep: stored PSD 4.0
        // V^2/Hz -> density sqrt(4.0) = 2.0 V/sqrt(Hz).
        let valid = pnoise_summary(Some(density_sweep(&[4.0])));
        assert_eq!(pnoise_node_density(&valid, "out").unwrap(), 2.0);
        // Missing node: any node other than the block's output node.
        let error = pnoise_node_density(&valid, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), UNKNOWN_NOPE);
        // A sweep carrying no `outputDensity` signal is the same
        // named unknown-node refusal.
        let other_signal = signal_summary("out|mag|", "V", &[100.0], &[4.0]);
        let other_sweep = SweepSummary {
            points: 1,
            sampled: 1,
            start: 100.0,
            stop: 100.0,
            truncated: false,
            signals: vec![other_signal],
        };
        let no_density = pnoise_summary(Some(other_sweep));
        let error = pnoise_node_density(&no_density, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "unknown node 'out' in PNoise sweep traces \
             (expected output node 'out' with density signal 'outputDensity')"
        );
        // Empty trace for the output node.
        let empty = pnoise_summary(Some(density_sweep(&[])));
        let error = pnoise_node_density(&empty, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "PNoise density trace for node 'out' ('outputDensity') is empty"
        );
        // A multi-point density trace is the named multi-point
        // refusal mirroring the noise helper.
        let multi = pnoise_summary(Some(density_sweep(&[9.0, 4.0, 1.0])));
        let error = pnoise_node_density(&multi, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "PNoise density trace for node 'out' ('outputDensity') has 3 points; \
             pnoise node density measure supports only single-frequency summaries \
             (exactly one point)"
        );
        // A non-finite stored PSD (and a negative one, whose square
        // root is not finite) is a named error, never clamped.
        for stored in [f64::NAN, -1.0] {
            let failed = pnoise_summary(Some(density_sweep(&[stored])));
            let error = pnoise_node_density(&failed, "out").unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime);
            assert_eq!(
                error.message(),
                "PNoise density for node 'out' is a non-finite value NaN"
            );
        }
    }

    #[test]
    fn pnoise_referred_density_is_sqrt_of_single_input_referred_sample_via_run_bound() {
        // The LTI resistive PNoise fixture (`pnoise_resistive_circuit`)
        // with referral on at the carrier (`VLO`, kappa = 0): `R1 =
        // R2 = 1 k` on a 1 kHz LO, single-frequency measure run at
        // 1700 Hz (clear of the DC crossings at 0/1000/2000 Hz for
        // `f0 = 1000` Hz, `H = 2`). Analytic OP referred closed form
        // at kappa = 0: the output PSD is `4 k T (R1||R2) = 4 k T
        // * 500` and the forward gain from the voltage probe `VLO`
        // (at the `lo` node) to `out` is the divider
        // `R2 / (R1 + R2) = 0.5`, so the referred PSD is the output
        // PSD divided by `0.5^2`, i.e. `4 k T * 2000` -- `V^2/Hz`
        // for this voltage probe. The 1e-12 S gmin shunt perturbs
        // the output PSD by ~2e-9 relative (the landed PNoise
        // resistive derivation, band 5e-9 on the output density)
        // and the divider gain by ~1e-9 relative; the referred
        // totals in the landed referral run_bound test are pinned
        // against OP noise only within 2e-8, so this test uses
        // that derived 2e-8 relative band on the square root
        // against the analytic value.
        const BAND: f64 = 2.0e-8;
        let root = package_unique_temp();
        let (circuit, period) = pnoise_resistive_circuit();
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pnoise {
                period,
                harmonics: 2,
                output_node: "out".to_string(),
                start_frequency: 1_700.0,
                stop_frequency: 1_700.0,
                points: 1,
                trajectory_steps: 0,
                input_source: Some("VLO".to_string()),
                conversion_sideband: 0,
                autonomous: false,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("pnoise referred density summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "pnoise");
        let block = summary.pnoise().expect("pnoise block");
        assert_eq!(block.input_source, Some("VLO".to_string()));
        assert_eq!(block.conversion_sideband, 0);
        assert_eq!(block.output_node, "out");
        assert_eq!(block.points, 1, "single-frequency run");
        assert!(block.integrated_input_variance.is_some());
        let sweep = summary.sweep().expect("pnoise sweep");
        assert_eq!(sweep.points, 1, "single-frequency run");
        assert_eq!(sweep.signals.len(), 2, "output + referred previews");
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "inputReferred")
            .expect("input referred signal");
        assert_eq!(signal.unit, "V^2/Hz", "voltage probe");
        assert_eq!(signal.samples, 1);
        assert_eq!(signal.preview, vec![(1_700.0, signal.first)]);
        assert_eq!(signal.first, signal.last);

        let density = pnoise_referred_density(&summary, "out").unwrap();
        assert_eq!(density, signal.first.sqrt());
        let output_psd = 4.0
            * icstudio_models::BOLTZMANN_CONSTANT
            * icstudio_models::NOMINAL_TEMPERATURE_K
            * (1_000.0 * 1_000.0 / 2_000.0);
        let gain = 1_000.0 / (1_000.0 + 1_000.0);
        let expected_psd = output_psd / (gain * gain);
        let expected = expected_psd.sqrt();
        println!("pnoise referred density {density:e}, analytic expected {expected:e}");
        assert!(
            (density - expected).abs() / expected <= BAND,
            "analytic referred density at pnoiseFreq {density} vs {expected}"
        );
        assert!(
            (signal.first - expected_psd).abs() / expected_psd <= BAND,
            "analytic referred PSD at pnoiseFreq {} vs {expected_psd}",
            signal.first
        );
        // A node the PNoise run did not measure at is unknown here.
        let error = pnoise_referred_density(&summary, "lo").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "unknown node 'lo' in PNoise sweep traces \
             (expected output node 'out' with density signal 'inputReferred')"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pnoise_referred_density_names_missing_referral_off_unknown_node_empty_multi_and_non_finite()
    {
        const NO_REFERRAL: &str = "summary has no PNoise referral traces for analysis";
        const REQUIRES: &str = "pnoise referred density requires a PNoise run summary";
        const REFERRAL_OFF: &str = "PNoise referral is off for analysis 'pnoise' \
             (input_source is None); pnoise referred density requires a PNoise run \
             with input referral on (input_source present)";
        // One sweep carrying the output preview plus an
        // `inputReferred` preview with the given referred values
        // (the referral-on summary shape), built on a shared axis.
        let referred_sweep = |referred: &[f64]| {
            let axis: Vec<f64> = referred
                .iter()
                .enumerate()
                .map(|(i, _)| 100.0 * (i as f64 + 1.0))
                .collect();
            SweepSummary {
                points: referred.len(),
                sampled: referred.len(),
                start: axis.first().copied().unwrap_or(0.0),
                stop: axis.last().copied().unwrap_or(0.0),
                truncated: false,
                signals: vec![
                    signal_summary("outputDensity", "V^2/Hz", &axis, &vec![4.0; referred.len()]),
                    signal_summary("inputReferred", "V^2/Hz", &axis, referred),
                ],
            }
        };
        let output_only_sweep = |values: &[f64]| {
            let axis: Vec<f64> = values
                .iter()
                .enumerate()
                .map(|(i, _)| 100.0 * (i as f64 + 1.0))
                .collect();
            SweepSummary {
                points: values.len(),
                sampled: values.len(),
                start: axis.first().copied().unwrap_or(0.0),
                stop: axis.last().copied().unwrap_or(0.0),
                truncated: false,
                signals: vec![signal_summary("outputDensity", "V^2/Hz", &axis, values)],
            }
        };
        let referred_block = || {
            let mut block = endpoint_pnoise_block();
            block.input_source = Some("VLO".to_string());
            block.conversion_sideband = -1;
            block.integrated_input_variance = Some(0.5);
            block
        };
        let referred_summary = |sweep: Option<SweepSummary>| {
            let mut summary = endpoint_test_summary("pnoise", None, sweep);
            summary.pnoise = Some(referred_block());
            summary
        };
        // An operating-point summary: the named no-referral-traces
        // error.
        let op = endpoint_test_summary("op", None, None);
        let error = pnoise_referred_density(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), format!("{NO_REFERRAL} 'op'; {REQUIRES}"));
        // A noise summary carrying its own `inputReferred` signal
        // is not a PNoise referral run however similar its traces
        // look: the strict PNoise-block gate refuses it by name,
        // never falling back to the ordinary noise signal.
        let mut noise = endpoint_test_summary("noise", None, Some(referred_sweep(&[9.0])));
        noise.noise = Some(endpoint_noise_block());
        let error = pnoise_referred_density(&noise, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_REFERRAL} 'noise'; {REQUIRES}")
        );
        // A PNoise-named summary with neither block nor sweep, one
        // with a block but no sweep, and one with a sweep but no
        // block are likewise refused.
        let bare = endpoint_test_summary("pnoise", None, None);
        let error = pnoise_referred_density(&bare, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_REFERRAL} 'pnoise'; {REQUIRES}")
        );
        let block_only = referred_summary(None);
        let error = pnoise_referred_density(&block_only, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_REFERRAL} 'pnoise'; {REQUIRES}")
        );
        let sweep_only = endpoint_test_summary("pnoise", None, Some(referred_sweep(&[9.0])));
        let error = pnoise_referred_density(&sweep_only, "out").unwrap_err();
        assert_eq!(
            error.message(),
            format!("{NO_REFERRAL} 'pnoise'; {REQUIRES}")
        );
        // Referral off (`input_source` None, the legacy
        // output-only sweep) is a DISTINCT named refusal -- never
        // the no-traces refusal, never a fallback to
        // `outputDensity` -- and it wins over the node check.
        let mut off = endpoint_test_summary("pnoise", None, Some(output_only_sweep(&[4.0])));
        off.pnoise = Some(endpoint_pnoise_block());
        let error = pnoise_referred_density(&off, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), REFERRAL_OFF);
        let error = pnoise_referred_density(&off, "nope").unwrap_err();
        assert_eq!(error.message(), REFERRAL_OFF);
        // A valid single-point referral sweep: stored referred
        // PSD 9.0 (probe units squared, here V^2/Hz) -> density
        // sqrt(9.0) = 3.0, read from `inputReferred`, never the
        // output preview's 4.0.
        let valid = referred_summary(Some(referred_sweep(&[9.0])));
        assert_eq!(pnoise_referred_density(&valid, "out").unwrap(), 3.0);
        // Missing node: any node other than the block's output node.
        let error = pnoise_referred_density(&valid, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "unknown node 'nope' in PNoise sweep traces \
             (expected output node 'out' with density signal 'inputReferred')"
        );
        // A referral-on sweep carrying no `inputReferred` signal
        // is the same named unknown-node refusal.
        let no_referred = referred_summary(Some(output_only_sweep(&[4.0])));
        let error = pnoise_referred_density(&no_referred, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "unknown node 'out' in PNoise sweep traces \
             (expected output node 'out' with density signal 'inputReferred')"
        );
        // Empty referred trace for the output node.
        let empty = referred_summary(Some(referred_sweep(&[])));
        let error = pnoise_referred_density(&empty, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "PNoise referred density trace for node 'out' ('inputReferred') is empty"
        );
        // A multi-point referred trace is the named multi-point
        // refusal mirroring `pnoise_node_density`.
        let multi = referred_summary(Some(referred_sweep(&[9.0, 4.0, 1.0])));
        let error = pnoise_referred_density(&multi, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "PNoise referred density trace for node 'out' ('inputReferred') has 3 points; \
             pnoise referred density measure supports only single-frequency summaries \
             (exactly one point)"
        );
        // A non-finite stored referred PSD (and a negative one,
        // whose square root is not finite) is a named error,
        // never clamped.
        for stored in [f64::NAN, -1.0] {
            let failed = referred_summary(Some(referred_sweep(&[stored])));
            let error = pnoise_referred_density(&failed, "out").unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime);
            assert_eq!(
                error.message(),
                "PNoise referred density for node 'out' is a non-finite value NaN"
            );
        }
    }

    #[test]
    fn pac_k0_node_magnitude_is_the_first_frequency_sample_via_run_bound() {
        // The LTI RC + probe PAC fixture (`pac_rc_sine_circuit` /
        // `pac_test_analysis`: R = 1 k, C = 1 uF, tau = 1 ms,
        // fc = 159.15... Hz; input frequencies 300..1700 Hz over two
        // points, so the first input frequency is the 300 Hz start).
        // For this LTI circuit the `k = 0` sideband reproduces the AC
        // magnitude at each input frequency (the landed
        // `pac_run_bound_lti_matches_ac_and_persists_every_sideband`
        // pin, band 5e-9 against `Circuit::ac`), and the analytic
        // first-frequency magnitude is `1 / sqrt(1 + (f_start/fc)^2)`.
        // The 1e-12 S gmin shunt perturbs that by ~1e-9 relative, so
        // the derived absolute band against the analytic value is
        // 1e-6 (the `tests/analog.rs` AC tolerance, as in the AC
        // helper test above). The preview is multi-point by design:
        // the helper returns its first sample with no multi-point
        // refusal.
        const BAND: f64 = 1.0e-6;
        let root = package_unique_temp();
        let (circuit, period) = pac_rc_sine_circuit(false);
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &pac_test_analysis(period),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("pac summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "pac");
        assert!(summary.pac().is_some());
        let sweep = summary.sweep().expect("pac sweep");
        assert_eq!(sweep.points, 2, "two-point input sweep");
        assert_eq!(sweep.start, 300.0, "first input frequency is the start");
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "out|mag|")
            .expect("out k=0 magnitude signal");
        assert_eq!(signal.samples, 2, "multi-point preview by design");
        assert_eq!(signal.preview[0].0, 300.0);
        // First-sample semantics pinned both ways: `first` and
        // `preview[0]` are the same sample (see the helper docs).
        assert_eq!(signal.preview[0].1, signal.first);

        let magnitude = pac_k0_node_magnitude(&summary, "out").unwrap();
        assert_eq!(magnitude, signal.first);
        assert_eq!(magnitude, signal.preview[0].1);
        let cutoff = 1.0 / (2.0 * std::f64::consts::PI * 1e-3);
        let expected = 1.0 / (1.0 + (300.0 / cutoff).powi(2)).sqrt();
        println!("pac k=0 magnitude {magnitude}, analytic expected {expected}");
        assert!(
            (magnitude - expected).abs() <= BAND,
            "analytic k=0 magnitude at start_frequency {magnitude} vs {expected}"
        );
        // The driven input node carries the unit probe phasor at k=0
        // in this fixture's AC-reference sense (see the landed PAC
        // LTI test): its first magnitude is the analytic RC transfer
        // input value, pinned via the out node above; the in node is
        // the probe node itself and must read finite and positive.
        let input_magnitude = pac_k0_node_magnitude(&summary, "in").unwrap();
        assert!(
            input_magnitude.is_finite() && input_magnitude > 0.0,
            "input k=0 magnitude {input_magnitude}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_k0_node_magnitude_names_no_pac_missing_node_empty_and_non_finite() {
        const NO_PAC: &str = "summary has no PAC sweep traces for analysis";
        const REQUIRES: &str = "pac k=0 node magnitude requires a PAC run summary";
        // An operating-point summary has node voltages but no sweep
        // and no PAC block: the named no-PAC-sweep error, never a
        // fallback to the OP voltage.
        let op = endpoint_test_summary("op", None, None);
        let error = pac_k0_node_magnitude(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), format!("{NO_PAC} 'op'; {REQUIRES}"));

        // AC, tran, PSS, HB, DC, and noise summaries are not PAC runs
        // however similar their traces look: the strict PAC-block
        // gate refuses each by name, sweeps included.
        let times = vec![0.0, 1.0];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let ac_signal = signal_summary("out|mag|", "V", &[1_000.0], &[0.5]);
        let ac_sweep = SweepSummary {
            points: 1,
            sampled: 1,
            start: 1_000.0,
            stop: 1_000.0,
            truncated: false,
            signals: vec![ac_signal],
        };
        let ac = endpoint_test_summary("ac", None, Some(ac_sweep));
        let error = pac_k0_node_magnitude(&ac, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PAC} 'ac'; {REQUIRES}"));
        let tran = endpoint_test_summary("tran", None, Some(sweep()));
        let error = pac_k0_node_magnitude(&tran, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), format!("{NO_PAC} 'tran'; {REQUIRES}"));
        let pss = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep()));
        let error = pac_k0_node_magnitude(&pss, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PAC} 'pss'; {REQUIRES}"));
        let mut hb = endpoint_test_summary("hb", None, Some(sweep()));
        hb.hb = Some(endpoint_hb_block());
        let error = pac_k0_node_magnitude(&hb, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PAC} 'hb'; {REQUIRES}"));
        let dc = dc_endpoint_test_summary(
            vec![signal_summary("out", "V", &[0.0, 1.0], &[0.0, 1.0])],
            2,
            1.0,
        );
        let error = pac_k0_node_magnitude(&dc, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PAC} 'dc'; {REQUIRES}"));
        let mut noise = endpoint_test_summary("noise", None, Some(sweep()));
        noise.noise = Some(endpoint_noise_block());
        let error = pac_k0_node_magnitude(&noise, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PAC} 'noise'; {REQUIRES}"));

        // A pac-named summary with neither block nor sweep, and one
        // with a block but no sweep, are likewise refused.
        let bare = endpoint_test_summary("pac", None, None);
        let error = pac_k0_node_magnitude(&bare, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PAC} 'pac'; {REQUIRES}"));
        let mut block_only = endpoint_test_summary("pac", None, None);
        block_only.pac = Some(endpoint_pac_block());
        let error = pac_k0_node_magnitude(&block_only, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PAC} 'pac'; {REQUIRES}"));

        // A valid multi-point PAC sweep: the first-frequency sample,
        // not the last and not a selection among points.
        let valid_signal = signal_summary(
            "out|mag|",
            "V",
            &[300.0, 1_000.0, 1_700.0],
            &[0.5, 0.25, 0.125],
        );
        assert_eq!(valid_signal.first, valid_signal.preview[0].1);
        assert_eq!(valid_signal.preview[0].0, 300.0);
        let valid_sweep = SweepSummary {
            points: 3,
            sampled: 3,
            start: 300.0,
            stop: 1_700.0,
            truncated: false,
            signals: vec![valid_signal],
        };
        let mut valid = endpoint_test_summary("pac", None, Some(valid_sweep));
        valid.pac = Some(endpoint_pac_block());
        assert_eq!(pac_k0_node_magnitude(&valid, "out").unwrap(), 0.5);

        // Missing node in an otherwise valid PAC sweep: the refusal
        // names the expected `<node>|mag|` magnitude lookup.
        let error = pac_k0_node_magnitude(&valid, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "unknown node 'nope' in PAC sweep traces \
             (expected magnitude signal 'nope|mag|')"
        );

        // A plainly named trace is not a magnitude signal: only
        // `<node>|mag|` counts, so a tran-shaped `out` trace under a
        // pac block is still the named unknown-node refusal.
        let mut plain = endpoint_test_summary("pac", None, Some(sweep()));
        plain.pac = Some(endpoint_pac_block());
        let error = pac_k0_node_magnitude(&plain, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "unknown node 'out' in PAC sweep traces \
             (expected magnitude signal 'out|mag|')"
        );

        // Empty trace for the named node.
        let empty_signal = signal_summary("out|mag|", "V", &[], &[]);
        assert_eq!(empty_signal.samples, 0);
        let empty_sweep = SweepSummary {
            points: 0,
            sampled: 0,
            start: 0.0,
            stop: 0.0,
            truncated: false,
            signals: vec![empty_signal],
        };
        let mut empty = endpoint_test_summary("pac", None, Some(empty_sweep));
        empty.pac = Some(endpoint_pac_block());
        let error = pac_k0_node_magnitude(&empty, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "PAC k=0 magnitude trace for node 'out' ('out|mag|') is empty"
        );

        // A non-finite first magnitude is a named error, never a
        // silently returned NaN (later samples stay finite here).
        let failed_signal = signal_summary("out|mag|", "V", &[300.0, 1_700.0], &[f64::NAN, 0.5]);
        assert!(failed_signal.first.is_nan());
        let failed_sweep = SweepSummary {
            points: 2,
            sampled: 2,
            start: 300.0,
            stop: 1_700.0,
            truncated: false,
            signals: vec![failed_signal],
        };
        let mut failed = endpoint_test_summary("pac", None, Some(failed_sweep));
        failed.pac = Some(endpoint_pac_block());
        let error = pac_k0_node_magnitude(&failed, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "PAC k=0 magnitude for node 'out' is a non-finite value NaN"
        );
    }

    /// RC low-pass (R = 1 k, C = 1 uF, tau = 1 ms) driven by a unit sine
    /// with `omega * tau = 1` (the `tests/pss.rs`/`tests/hb.rs` fixture),
    /// so the exact steady state of `out` is
    /// `(sin(omega t) - cos(omega t)) / 2`.
    fn hb_rc_sine_circuit() -> (Circuit, f64) {
        let tau = 1e-3;
        let omega = 1.0 / tau;
        let frequency = omega / (2.0 * std::f64::consts::PI);
        let period = 1.0 / frequency;
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "V1",
            input,
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.capacitor("C1", output, ground, 1.0e-6);
        (circuit, period)
    }

    /// Direct `run_bound` call for the HB tests: a non-persisted Moderate-
    /// style dispatch against an inert canonical text (the identity hash
    /// only), with the accuracy/adaptive knobs the caller names.
    fn run_bound_for_test(
        root: &Path,
        circuit: &Circuit,
        analysis: &Analysis,
        accuracy: AccuracyMode,
        adaptive: bool,
    ) -> Result<SimulationSummary, SimulationError> {
        run_bound(
            root,
            circuit,
            "rcsine-canonical",
            "rcsine",
            "open_demo_level1",
            analysis,
            accuracy,
            false,
            SolverKind::Dense,
            adaptive,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
    }

    #[test]
    fn hb_identity_folds_period_and_harmonics_not_the_derived_sample_count() {
        let analysis = Analysis::Hb {
            period: 1e-3,
            harmonics: 5,
        };
        assert_eq!(analysis.name(), "hb");
        // The exact per-analysis format, mirroring the PSS line. The
        // derived sample count M = 3 * (2H + 1) = 33 is not folded, so
        // the text carries period and harmonics only.
        assert_eq!(
            analysis.identity_text(),
            "analysis: hb period=0.001 harmonics=5\n"
        );
        assert!(!analysis.identity_text().contains("33"));
        assert!(!analysis.identity_text().contains("samples"));

        // Differing period or harmonics fold differently (and therefore
        // hash to a different run id); the identical analysis folds alike.
        let other_period = Analysis::Hb {
            period: 2e-3,
            harmonics: 5,
        };
        let other_harmonics = Analysis::Hb {
            period: 1e-3,
            harmonics: 3,
        };
        assert_ne!(analysis.identity_text(), other_period.identity_text());
        assert_ne!(analysis.identity_text(), other_harmonics.identity_text());
        assert_eq!(analysis.identity_text(), analysis.identity_text());
        let base = "model-package: open_demo_level1\n";
        let run = |text: &str| run_identity("rcsine", "hb", &format!("{base}{text}"));
        assert_ne!(
            run(&analysis.identity_text()),
            run(&other_period.identity_text())
        );
        assert_ne!(
            run(&analysis.identity_text()),
            run(&other_harmonics.identity_text())
        );
        // HB does not collide with PSS at the same period.
        let pss_identity = Analysis::Pss {
            period: 1e-3,
            time_step: 5e-6,
        }
        .identity_text();
        assert_ne!(analysis.identity_text(), pss_identity);

        // The builder mirrors `pss()`: same defaults, HB analysis only.
        let request = SimulationRequest::hb("rcsine", 1e-3, 5);
        assert_eq!(request.schematic_name, "rcsine");
        assert_eq!(request.analysis, analysis);
        assert_eq!(request.device_package, DEFAULT_DEVICE_PACKAGE);
        assert_eq!(request.model_package, DEFAULT_MODEL_PACKAGE);
        assert!(!request.persist);
        assert_eq!(request.solver, SolverKind::SparseLu);
        assert!(!request.adaptive);
        assert_eq!(request.temperature_k, None);
    }

    #[test]
    fn hb_json_block_is_absent_from_legacy_op_tran_and_pss_summaries() {
        // `endpoint_test_summary` carries `hb: None`, exactly as every
        // non-HB run_bound arm does, so its three legacy shapes must emit
        // no hb block (legacy JSON byte-identical).
        let op = endpoint_test_summary("op", None, None);
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let tran = endpoint_test_summary("tran", None, Some(sweep()));
        let pss = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep()));
        for summary in [&op, &tran, &pss] {
            assert!(
                !summary.to_json().contains("\"hb\":{"),
                "legacy {} JSON gained an hb block: {}",
                summary.analysis(),
                summary.to_json()
            );
            assert!(summary.hb().is_none());
        }
        // The op shape is pinned byte-for-byte at its legacy form.
        assert_eq!(
            op.to_json(),
            "{\"analysis\":\"op\",\"runId\":\"endpoint-test\",\"accuracy\":\
             {\"mode\":\"moderate\",\"reltol\":1.00000e-6,\"abstol\":1.00000e-9,\
             \"vntol\":1.00000e-9,\"maxIterations\":200},\"iterations\":0,\
             \"converged\":true,\"solver\":\"dense\",\"nodeVoltages\":[]}"
        );
        // The PSS block still appears for pss and only for pss.
        assert!(!tran.to_json().contains("\"pss\":"));
        assert!(pss.to_json().contains("\"pss\":{"));
    }

    #[test]
    fn hb_run_bound_matches_the_analytic_rc_sine_steady_state() {
        // Band derivation (mirrors `tests/hb.rs`): the analytic solution
        // ignores the `GMIN = 1e-12` S shunt (~5e-10 perturbation at these
        // admittances), and at Conservative (`reltol = 1e-9`,
        // `abstol = vntol = 1e-12`) the weighted Newton stopping rule
        // bounds a coefficient error by ~2e-9 V. Asserted band 5e-9.
        const BAND: f64 = 5.0e-9;
        let root = package_unique_temp();
        let (circuit, period) = hb_rc_sine_circuit();
        let harmonics = 2usize;
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Hb { period, harmonics },
            AccuracyMode::Conservative,
            false,
        )
        .unwrap();
        println!("hb summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "hb");
        assert!(summary.pss().is_none());
        let counters = summary.hb().expect("hb counters");
        assert!((counters.period - period).abs() <= 1e-12 * period);
        assert_eq!(counters.harmonics, harmonics);
        assert_eq!(counters.samples_per_period, 3 * (2 * harmonics + 1));
        assert!(counters.newton_iterations >= 1, "{counters:?}");
        assert!(counters.residual_ratio <= 1.0, "{counters:?}");
        assert!(counters.tail_ratio <= 1.0, "{counters:?}");
        assert_eq!(
            summary.iterations(),
            counters.newton_iterations,
            "summary iterations must be the HB Newton count"
        );

        let json = summary.to_json();
        assert!(json.contains("\"analysis\":\"hb\""), "{json}");
        assert!(json.contains("\"hb\":{\"period\":"), "{json}");
        assert!(json.contains("\"harmonics\":2"), "{json}");
        assert!(json.contains("\"samplesPerPeriod\":15"), "{json}");
        assert!(json.contains("\"newtonIterations\":"), "{json}");
        assert!(json.contains("\"residualRatio\":"), "{json}");
        assert!(json.contains("\"tailRatio\":"), "{json}");
        assert!(!json.contains("\"pss\":{"), "{json}");

        // H = 2 gives 15 samples + the endpoint = 16 points, so the
        // bounded preview carries the whole trace.
        let sweep = summary.sweep().expect("hb sweep");
        assert_eq!(sweep.points, counters.samples_per_period + 1);
        assert_eq!(sweep.start, 0.0);
        assert!((sweep.stop - period).abs() <= 1e-12 * period);
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "out")
            .expect("out signal");
        assert_eq!(signal.samples, counters.samples_per_period + 1);
        assert_eq!(signal.preview.len(), signal.samples);
        let omega = 2.0 * std::f64::consts::PI / period;
        let mut worst = 0.0f64;
        for &(t, value) in &signal.preview {
            let exact = (omega * t - std::f64::consts::PI / 4.0).sin() / std::f64::consts::SQRT_2;
            worst = worst.max((value - exact).abs());
        }
        println!("hb rc-sine: worst |vout - analytic| = {worst:e} (band {BAND:e})");
        assert!(worst <= BAND, "worst preview error {worst:e}");
        // Endpoint (`tau = T`; by periodicity, the `tau = 0` value):
        // sin(2*pi - pi/4) / sqrt(2) = -1/2.
        let endpoint = signal.last;
        assert_eq!(endpoint, signal.preview.last().unwrap().1);
        assert!(
            (endpoint + 0.5).abs() <= BAND,
            "analytic endpoint {endpoint}"
        );
        assert!(
            (signal.first + 0.5).abs() <= BAND,
            "analytic start {}",
            signal.first
        );
        // Fundamental coefficients from the preview samples (the last
        // preview point is the duplicated period endpoint, excluded):
        // vout = (sin wt - cos wt) / 2, i.e. cos1 = -0.5, sin1 = +0.5.
        let samples = counters.samples_per_period;
        let values: Vec<f64> = signal.preview[..samples]
            .iter()
            .map(|&(_, value)| value)
            .collect();
        let dc = values.iter().sum::<f64>() / samples as f64;
        let mut cos_sum = 0.0;
        let mut sin_sum = 0.0;
        for (index, value) in values.iter().enumerate() {
            let theta = 2.0 * std::f64::consts::PI * index as f64 / samples as f64;
            cos_sum += value * theta.cos();
            sin_sum += value * theta.sin();
        }
        let cos1 = 2.0 * cos_sum / samples as f64;
        let sin1 = 2.0 * sin_sum / samples as f64;
        println!("hb rc-sine: dc={dc:e} cos1={cos1:e} sin1={sin1:e}");
        assert!((cos1 + 0.5).abs() <= BAND, "cos1 {cos1:e}");
        assert!((sin1 - 0.5).abs() <= BAND, "sin1 {sin1:e}");
        assert!(dc.abs() <= 1e-9, "dc {dc:e}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hb_adaptive_request_is_rejected_as_a_request_error() {
        // `validate_adaptive` rejects every non-tran analysis centrally;
        // HB inherits that rejection through `run_bound` before any solve,
        // mirroring the PSS adaptive-rejection test in `tests/pss.rs`.
        let root = package_unique_temp();
        let (circuit, period) = hb_rc_sine_circuit();
        let analysis = Analysis::Hb {
            period,
            harmonics: 5,
        };
        let direct = validate_adaptive(true, &analysis).unwrap_err();
        assert_eq!(direct.kind(), SimulationErrorKind::Request);
        assert!(
            direct
                .message()
                .contains("adaptive is only supported for tran"),
            "{}",
            direct.message()
        );
        let error = run_bound_for_test(&root, &circuit, &analysis, AccuracyMode::Moderate, true)
            .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Request, "{error}");
        assert!(
            error
                .message()
                .contains("adaptive is only supported for tran"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn hb_named_core_rejections_surface_through_run_bound() {
        let root = package_unique_temp();

        // Pulse source: the core HB rejection surfaces unchanged as a
        // runtime simulation error naming the source.
        {
            let mut circuit = Circuit::new();
            let input = circuit.node("in");
            let ground = circuit.ground();
            circuit.voltage_waveform(
                "VP",
                input,
                ground,
                crate::Waveform::Pulse {
                    initial: 0.0,
                    pulsed: 1.0,
                    delay: 0.0,
                    rise: 0.0,
                    fall: 0.0,
                    width: 1.0e-4,
                    period: 1.0e-3,
                },
            );
            circuit.resistor("R1", input, ground, 1_000.0);
            let error = run_bound_for_test(
                &root,
                &circuit,
                &Analysis::Hb {
                    period: 1e-3,
                    harmonics: 5,
                },
                AccuracyMode::Moderate,
                false,
            )
            .unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
            assert!(error.message().contains("pulse source"), "{error}");
            assert!(error.message().contains("VP"), "{error}");
        }

        // Harmonics outside 1..=10: `HbOptions::validate` runs inside
        // `harmonic_balance`, so the named validation error surfaces
        // through `run_bound` as a runtime simulation error.
        let (circuit, period) = hb_rc_sine_circuit();
        for harmonics in [0usize, 11usize] {
            let error = run_bound_for_test(
                &root,
                &circuit,
                &Analysis::Hb { period, harmonics },
                AccuracyMode::Moderate,
                false,
            )
            .unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
            assert!(
                error
                    .message()
                    .contains("HB harmonics must be between 1 and 10"),
                "{error}"
            );
            assert!(
                error.message().contains(&format!("got {harmonics}")),
                "{error}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// RC low-pass (R = 1 k, C = 1 uF, tau = 1 ms) with a 1 kHz LO
    /// sine (`VLO`, period 1 ms) and a distinct probe voltage source
    /// `VPROBE` in series between the LO node and the network input:
    /// a plain 0 V DC source in the PAC circuit, a unit AC phasor in
    /// the AC-reference circuit (`probe_ac`), so the `k = 0` PAC
    /// block must reproduce `Circuit::ac` on the reference circuit.
    /// The circuit is LTI, so every `k != 0` sideband must vanish.
    fn pac_rc_sine_circuit(probe_ac: bool) -> (Circuit, f64) {
        let period = 1.0e-3;
        let mut circuit = Circuit::new();
        let lo = circuit.node("lo");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VLO",
            lo,
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        if probe_ac {
            circuit.voltage_source_ac("VPROBE", lo, input, 0.0, crate::Complex::real(1.0));
        } else {
            circuit.voltage_source("VPROBE", lo, input, 0.0);
        }
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.capacitor("C1", output, ground, 1.0e-6);
        (circuit, period)
    }

    fn pac_test_analysis(period: f64) -> Analysis {
        pac_test_analysis_for(period, "VPROBE")
    }

    fn pac_test_analysis_for(period: f64, input_source: &str) -> Analysis {
        Analysis::Pac {
            period,
            harmonics: 1,
            input_source: input_source.to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 0,
            autonomous: false,
        }
    }

    fn endpoint_pac_block() -> PacSummary {
        PacSummary {
            period: 1e-3,
            harmonics: 1,
            samples_per_period: 9,
            input_source: "VPROBE".to_string(),
            residual_ratio: 0.5,
            tail_ratio: 0.25,
            hb_newton_iterations: 3,
            hb_residual_ratio: 0.125,
            hb_tail_ratio: 0.0625,
            trajectory: PacTrajectory::Hb,
            trajectory_phase_time: 0.0,
            pss_period_evaluations: 0,
        }
    }

    #[test]
    fn pac_identity_folds_all_fields_not_the_derived_frequency_list() {
        let variant = |period: f64,
                       harmonics: usize,
                       input_source: &str,
                       start_frequency: f64,
                       stop_frequency: f64,
                       points: usize| {
            Analysis::Pac {
                period,
                harmonics,
                input_source: input_source.to_string(),
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps: 0,
                autonomous: false,
            }
        };
        let analysis = variant(1e-3, 1, "VPROBE", 300.0, 1700.0, 2);
        assert_eq!(analysis.name(), "pac");
        // The exact fold: every stored field, and nothing derived.
        // The log-spaced frequency list itself is a pure function of
        // start/stop/points (the core `ac_frequencies`), so folding
        // the three sweep fields folds the list exactly; the
        // derived sample count `3 * (2H + 1)` is not folded either.
        assert_eq!(
            analysis.identity_text(),
            "analysis: pac period=0.001 harmonics=1 input=VPROBE start=300 stop=1700 points=2\n"
        );
        assert!(!analysis.identity_text().contains("frequencies"));
        assert!(!analysis.identity_text().contains("samples"));
        assert!(!analysis.identity_text().contains("9"));

        // Each field differing folds differently (and therefore
        // hashes to a different run id); the identical analysis
        // folds alike.
        let others = [
            variant(2e-3, 1, "VPROBE", 300.0, 1700.0, 2),
            variant(1e-3, 2, "VPROBE", 300.0, 1700.0, 2),
            variant(1e-3, 1, "VLO", 300.0, 1700.0, 2),
            variant(1e-3, 1, "", 300.0, 1700.0, 2),
            variant(1e-3, 1, "VPROBE", 301.0, 1700.0, 2),
            variant(1e-3, 1, "VPROBE", 300.0, 1701.0, 2),
            variant(1e-3, 1, "VPROBE", 300.0, 1700.0, 3),
        ];
        let base = "model-package: open_demo_level1\n";
        let run = |text: &str| run_identity("pacrc", "pac", &format!("{base}{text}"));
        for other in &others {
            assert_ne!(analysis.identity_text(), other.identity_text(), "{other:?}");
            assert_ne!(
                run(&analysis.identity_text()),
                run(&other.identity_text()),
                "{other:?}"
            );
        }
        assert_eq!(analysis.identity_text(), analysis.identity_text());
        // PAC does not collide with HB at the same period/harmonics.
        assert_ne!(
            analysis.identity_text(),
            Analysis::Hb {
                period: 1e-3,
                harmonics: 1,
            }
            .identity_text()
        );

        // The builder mirrors `hb()`: same defaults, PAC analysis
        // only, and the generic setters chain onto it.
        let request =
            SimulationRequest::pac("pacrc", 1e-3, 1, "VPROBE", 300.0, 1700.0, 2, 0, false);
        assert_eq!(request.schematic_name, "pacrc");
        assert_eq!(request.analysis, analysis);
        assert_eq!(request.device_package, DEFAULT_DEVICE_PACKAGE);
        assert_eq!(request.model_package, DEFAULT_MODEL_PACKAGE);
        assert!(!request.persist);
        assert_eq!(request.solver, SolverKind::SparseLu);
        assert!(!request.adaptive);
        assert_eq!(request.temperature_k, None);
        assert!(request.with_persist(true).persist);
        // An empty builder input source is carried as the empty
        // string (the documented default); `resolve` fills it.
        let defaulted = SimulationRequest::pac("pacrc", 1e-3, 1, "", 300.0, 1700.0, 2, 0, false);
        assert_eq!(defaulted.analysis, variant(1e-3, 1, "", 300.0, 1700.0, 2));
    }

    #[test]
    fn pac_json_block_is_absent_from_legacy_summaries_and_present_for_pac() {
        // `endpoint_test_summary` carries `pac: None`, exactly as
        // every non-PAC run_bound arm does, so its legacy shapes
        // must emit no pac block (legacy JSON byte-identical).
        let op = endpoint_test_summary("op", None, None);
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let tran = endpoint_test_summary("tran", None, Some(sweep()));
        let pss = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep()));
        let mut hb = endpoint_test_summary("hb", None, Some(sweep()));
        hb.hb = Some(endpoint_hb_block());
        for summary in [&op, &tran, &pss, &hb] {
            assert!(
                !summary.to_json().contains("\"pac\":{"),
                "legacy {} JSON gained a pac block: {}",
                summary.analysis(),
                summary.to_json()
            );
            assert!(summary.pac().is_none());
        }
        // The op shape is pinned byte-for-byte at its legacy form
        // (unmodified by the pac block).
        assert_eq!(
            op.to_json(),
            "{\"analysis\":\"op\",\"runId\":\"endpoint-test\",\"accuracy\":\
             {\"mode\":\"moderate\",\"reltol\":1.00000e-6,\"abstol\":1.00000e-9,\
             \"vntol\":1.00000e-9,\"maxIterations\":200},\"iterations\":0,\
             \"converged\":true,\"solver\":\"dense\",\"nodeVoltages\":[]}"
        );
        // The HB block still appears for hb and only for hb.
        assert!(hb.to_json().contains("\"hb\":{"));
        assert!(!tran.to_json().contains("\"hb\":"));

        // A PAC summary emits exactly one pac block, with the
        // HB-style key naming.
        let mut pac = endpoint_test_summary("pac", None, Some(sweep()));
        pac.pac = Some(endpoint_pac_block());
        let json = pac.to_json();
        assert!(
            json.contains(
                "\"pac\":{\"period\":0.001,\"harmonics\":1,\"samplesPerPeriod\":9,\
                 \"inputSource\":\"VPROBE\",\"residualRatio\":0.5,\"tailRatio\":0.25,\
                 \"hbNewtonIterations\":3,\"hbResidualRatio\":0.125,\"hbTailRatio\":0.0625}"
            ),
            "{json}"
        );
        assert!(!json.contains("\"hb\":{"), "{json}");
        assert!(pac.pac().is_some());
    }

    #[test]
    fn pac_resolve_defaults_empty_input_source_to_the_first_source() {
        let (circuit, period) = pac_rc_sine_circuit(false);
        // The first independent source in element order is `VLO`
        // (the LO sine), ahead of the distinct probe `VPROBE`.
        let resolved = pac_test_analysis_for(period, "").resolve(&circuit).unwrap();
        assert_eq!(resolved, pac_test_analysis_for(period, "VLO"));
        // The defaulted run and the explicit-`VLO` run are the same
        // analysis, hence the same run id.
        assert_eq!(
            resolved.identity_text(),
            pac_test_analysis_for(period, "VLO").identity_text()
        );
        // An explicit valid probe is kept unchanged.
        assert_eq!(
            pac_test_analysis(period).resolve(&circuit).unwrap(),
            pac_test_analysis(period)
        );
        // Unknown names — and names of non-source elements — are
        // named errors in the noise voice, never silently replaced.
        for unknown in ["NOPE", "R1"] {
            let error = pac_test_analysis_for(period, unknown)
                .resolve(&circuit)
                .unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
            assert_eq!(
                error.message(),
                format!("unknown independent source '{unknown}'")
            );
        }
        // No independent source at all: the empty default has
        // nothing to select.
        let mut sourceless = Circuit::new();
        let a = sourceless.node("a");
        let ground = sourceless.ground();
        sourceless.resistor("R1", a, ground, 1_000.0);
        let error = pac_test_analysis_for(period, "")
            .resolve(&sourceless)
            .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert_eq!(error.message(), "pac analysis needs an independent source");
    }

    #[test]
    fn dc_resolve_accepts_bare_instance_names_and_case_insensitive() {
        let mut circuit = Circuit::new();
        let in_node = circuit.node("in");
        let mid_node = circuit.node("mid");
        let ground = circuit.ground();
        circuit.voltage_source("V_VIN", in_node, ground, 1.8);
        circuit.resistor("R1", in_node, mid_node, 1_000.0);
        circuit.current_source("I_IBIAS", mid_node, ground, 1.0e-3);

        let dc = |source: &str| Analysis::Dc {
            source: source.to_string(),
            start: 0.0,
            stop: 1.8,
            step: 0.9,
        };
        assert_eq!(dc("V_VIN").resolve(&circuit).unwrap(), dc("V_VIN"));
        assert_eq!(dc("VIN").resolve(&circuit).unwrap(), dc("V_VIN"));
        assert_eq!(dc("vin").resolve(&circuit).unwrap(), dc("V_VIN"));
        assert_eq!(dc("IBIAS").resolve(&circuit).unwrap(), dc("I_IBIAS"));
        assert_eq!(dc("ibias").resolve(&circuit).unwrap(), dc("I_IBIAS"));
        let err = dc("NOPE").resolve(&circuit).unwrap_err();
        assert_eq!(err.kind(), SimulationErrorKind::Runtime);
        assert_eq!(err.message(), "unknown independent source 'NOPE'");
    }

    #[test]
    fn pac_run_bound_defaults_an_empty_input_source_to_the_first_source() {
        // Direct `run_bound` dispatch (entry points resolve first;
        // the arm resolves idempotently too): an empty input source
        // runs against the first independent source, `VLO`.
        let root = package_unique_temp();
        let (circuit, period) = pac_rc_sine_circuit(false);
        let analysis = pac_test_analysis_for(period, "");
        let summary =
            run_bound_for_test(&root, &circuit, &analysis, AccuracyMode::Moderate, false).unwrap();
        let counters = summary.pac().expect("pac counters");
        assert_eq!(counters.input_source, "VLO");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_run_bound_lti_matches_ac_and_persists_every_sideband() {
        // GMIN-derived band (mirroring `tests/pac.rs` S1): the PAC
        // linear stamps include the `GMIN = 1e-12` S shunt on every
        // node while `Circuit::ac` stamps no GMIN; against the
        // fixture's ~1e-3 S branch admittances and O(1) V phasors
        // that perturbs a coefficient by ~1e-9, and dense-LU
        // roundoff at this size is orders below. Asserted band 5e-9.
        const BAND: f64 = 5.0e-9;
        let root = package_unique_temp();
        ProjectStore::create(
            &root,
            "pac-demo",
            icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
        )
        .unwrap();
        let (circuit, period) = pac_rc_sine_circuit(false);
        let analysis = pac_test_analysis(period);
        let summary = run_bound(
            &root,
            &circuit,
            "pac-canonical",
            "pacrc",
            "open_demo_level1",
            &analysis,
            AccuracyMode::Conservative,
            true,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        println!("pac summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "pac");
        assert!(summary.hb().is_none());
        assert!(summary.pss().is_none());
        assert!(summary.noise().is_none());
        let counters = summary.pac().expect("pac counters");
        assert!((counters.period - period).abs() <= 1e-12 * period);
        assert_eq!(counters.harmonics, 1);
        assert_eq!(
            counters.samples_per_period,
            3 * (2 * counters.harmonics + 1)
        );
        assert_eq!(counters.input_source, "VPROBE");
        assert!(counters.residual_ratio <= 1.0, "{counters:?}");
        assert!(counters.hb_residual_ratio <= 1.0, "{counters:?}");
        assert!(
            counters.hb_newton_iterations >= 1,
            "hb trajectory must have iterated: {counters:?}"
        );
        assert_eq!(
            summary.iterations(),
            counters.hb_newton_iterations,
            "summary iterations must be the HB Newton count"
        );

        let json = summary.to_json();
        assert!(json.contains("\"analysis\":\"pac\""), "{json}");
        assert!(json.contains("\"pac\":{\"period\":"), "{json}");
        assert!(json.contains("\"harmonics\":1"), "{json}");
        assert!(json.contains("\"samplesPerPeriod\":9"), "{json}");
        assert!(json.contains("\"inputSource\":\"VPROBE\""), "{json}");
        assert!(json.contains("\"residualRatio\":"), "{json}");
        assert!(json.contains("\"tailRatio\":"), "{json}");
        assert!(json.contains("\"hbNewtonIterations\":"), "{json}");
        assert!(json.contains("\"hbResidualRatio\":"), "{json}");
        assert!(json.contains("\"hbTailRatio\":"), "{json}");
        assert!(!json.contains("\"hb\":{"), "{json}");

        // The summary sweep is the k=0 preview only: three
        // `<node>|mag|` signals over the input-frequency axis, no
        // sideband signals, whatever the persisted set carries.
        let sweep = summary.sweep().expect("pac sweep");
        assert_eq!(sweep.points, 2);
        assert_eq!(sweep.start, 300.0);
        assert_eq!(sweep.stop, 1700.0);
        let names: Vec<&str> = sweep.signals.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["lo|mag|", "in|mag|", "out|mag|"]);
        for signal in &sweep.signals {
            assert_eq!(signal.samples, 2);
            assert_eq!(signal.unit, "V");
            assert!(!signal.name.contains("sb"), "{}", signal.name);
        }

        // AC reference magnitudes per node and input frequency.
        let frequencies = [300.0, 1700.0];
        let (ac_circuit, _) = pac_rc_sine_circuit(true);
        let ac_magnitude = |node: &str, frequency: f64| {
            ac_circuit
                .ac(frequency)
                .unwrap()
                .voltage(node)
                .unwrap()
                .magnitude()
        };
        let mut worst_summary = 0.0f64;
        for signal in &sweep.signals {
            let node = signal.name.strip_suffix("|mag|").unwrap();
            for (index, frequency) in frequencies.iter().enumerate() {
                let (axis, value) = signal.preview[index];
                assert_eq!(axis, *frequency);
                worst_summary = worst_summary.max((value - ac_magnitude(node, *frequency)).abs());
            }
        }
        println!("pac k0 summary vs AC: worst |diff| = {worst_summary:e} (band {BAND:e})");
        assert!(
            worst_summary <= BAND,
            "k=0 summary magnitudes differ from AC by {worst_summary:e}"
        );

        // Persisted: the full sideband contract — every non-ground
        // node x every sideband, signed offsets (`sb+0` included),
        // ground excluded, over the input-frequency axis.
        assert_eq!(summary.persisted_run(), Some(summary.run_id()));
        let stored = ResultStore::open(&results_root(&root).join(summary.run_id())).unwrap();
        assert_eq!(stored.manifest().analysis, "pac");
        assert_eq!(stored.manifest().run_id, summary.run_id());
        assert_eq!(stored.signals().len(), 9);
        for name in [
            "lo|sb+0|mag|",
            "in|sb-1|mag|",
            "in|sb+0|mag|",
            "in|sb+1|mag|",
            "out|sb-1|mag|",
            "out|sb+0|mag|",
            "out|sb+1|mag|",
        ] {
            assert!(stored.signals().contains_key(name), "missing {name}");
        }
        assert!(!stored.signals().contains_key("0|sb+0|mag|"));
        let carrier_scale = stored
            .signals()
            .values()
            .flat_map(|signal| signal.values.iter().copied())
            .fold(0.0, f64::max);
        assert!(carrier_scale > 0.1, "probe transfer suspiciously small");
        let mut worst_carrier = 0.0f64;
        let mut worst_sideband_rel = 0.0f64;
        for signal in stored.signals().values() {
            assert_eq!(signal.unit, "V");
            assert_eq!(signal.axis, frequencies.to_vec());
            assert_eq!(signal.values.len(), frequencies.len());
            let (node, offset) = signal
                .name
                .split_once('|')
                .map(|(n, rest)| (n, rest.trim_start_matches("sb").trim_end_matches("|mag|")))
                .unwrap();
            if offset == "+0" {
                for (index, frequency) in frequencies.iter().enumerate() {
                    worst_carrier = worst_carrier
                        .max((signal.values[index] - ac_magnitude(node, *frequency)).abs());
                }
            } else {
                for value in &signal.values {
                    worst_sideband_rel = worst_sideband_rel.max(value / carrier_scale);
                }
            }
        }
        println!(
            "pac persisted: worst |k0 - AC| = {worst_carrier:e} (band {BAND:e}); \
             worst |k!=0|/carrier = {worst_sideband_rel:e}; carrier = {carrier_scale:e}"
        );
        assert!(
            worst_carrier <= BAND,
            "persisted k=0 magnitudes differ from AC by {worst_carrier:e}"
        );
        assert!(
            worst_sideband_rel <= 1e-12,
            "LTI sidebands should be machine-zero relative to carrier, got {worst_sideband_rel:e}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_current_probe_persists_volt_per_amp_sideband_units() {
        // A current-source probe drives a unit ampere phasor, so
        // every persisted sideband magnitude (node volts per probe
        // ampere) carries unit `V/A` — spot-checked on the full
        // persisted path, summary preview included.
        let root = package_unique_temp();
        ProjectStore::create(
            &root,
            "pac-demo",
            icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
        )
        .unwrap();
        let period = 1.0e-3;
        let mut circuit = Circuit::new();
        let lo = circuit.node("lo");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VLO",
            lo,
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", lo, output, 1_000.0);
        circuit.capacitor("C1", output, ground, 1.0e-6);
        circuit.current_source("IPROBE", output, ground, 0.0);
        let analysis = Analysis::Pac {
            period,
            harmonics: 1,
            input_source: "IPROBE".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 0,
            autonomous: false,
        };
        let summary = run_bound(
            &root,
            &circuit,
            "pac-canonical",
            "pacrc",
            "open_demo_level1",
            &analysis,
            AccuracyMode::Moderate,
            true,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(summary.pac().expect("pac counters").input_source, "IPROBE");
        let sweep = summary.sweep().expect("pac sweep");
        for signal in &sweep.signals {
            assert_eq!(signal.unit, "V/A", "{}", signal.name);
        }
        let stored = ResultStore::open(&results_root(&root).join(summary.run_id())).unwrap();
        assert_eq!(stored.manifest().analysis, "pac");
        // Non-ground nodes x sidebands -1..=1.
        assert_eq!(stored.signals().len(), 6);
        for signal in stored.signals().values() {
            assert_eq!(signal.unit, "V/A", "{}", signal.name);
            assert_eq!(signal.axis, vec![300.0, 1700.0]);
            assert!(
                signal.values.iter().all(|v| v.is_finite()),
                "{}",
                signal.name
            );
        }
        assert!(stored.signals().contains_key("out|sb+0|mag|"));
        assert!(stored.signals().contains_key("out|sb+1|mag|"));
        assert!(stored.signals().contains_key("out|sb-1|mag|"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_named_core_rejections_surface_through_run_bound() {
        let root = package_unique_temp();
        let (circuit, period) = pac_rc_sine_circuit(false);

        // DC crossing: at `f_in = f0` the `k = -1` sideband sits
        // exactly at DC; `PacOptions::validate` rejects it by name
        // and the `SimError` surfaces as a runtime simulation error.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pac {
                period,
                harmonics: 1,
                input_source: "VPROBE".to_string(),
                start_frequency: 1_000.0,
                stop_frequency: 1_000.0,
                points: 1,
                trajectory_steps: 0,
                autonomous: false,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(error.message().contains("crosses DC"), "{error}");

        // The 64-point cap is inherited the same way.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pac {
                period,
                harmonics: 1,
                input_source: "VPROBE".to_string(),
                start_frequency: 300.0,
                stop_frequency: 1700.0,
                points: 65,
                trajectory_steps: 0,
                autonomous: false,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error
                .message()
                .contains("input point count 65 exceeds the cap 64"),
            "{error}"
        );

        // Unknown input source: the resolve-pattern rejection.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &pac_test_analysis_for(period, "NOPE"),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert_eq!(error.message(), "unknown independent source 'NOPE'");

        // The graded work cap, through `run_bound`: a 22-unknown
        // resistor ladder at H = 10 has block 462, so 64 points
        // estimate 64 * 462^3 ~= 6.3e9 block^3-units, over the
        // 2.0e9 cap — refused by name before any solve (the ladder
        // is never actually solved here).
        let mut ladder = Circuit::new();
        let ground = ladder.ground();
        let nodes: Vec<usize> = (1..=20usize)
            .map(|i| ladder.node(&format!("n{i}")))
            .collect();
        ladder.voltage_waveform(
            "VLO",
            nodes[0],
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        ladder.voltage_source("VPROBE", nodes[0], nodes[1], 0.0);
        for (index, pair) in nodes.windows(2).enumerate() {
            ladder.resistor(&format!("R{}", index + 1), pair[0], pair[1], 1_000.0);
        }
        ladder.resistor("RL", nodes[19], ground, 1_000.0);
        let error = run_bound_for_test(
            &root,
            &ladder,
            &Analysis::Pac {
                period: 1e-3,
                harmonics: 10,
                input_source: "VPROBE".to_string(),
                start_frequency: 300.0,
                stop_frequency: 1700.0,
                points: 64,
                trajectory_steps: 0,
                autonomous: false,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(error.message().contains("PAC work estimate"), "{error}");
        assert!(
            error.message().contains("exceeds the cap 2000000000"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_adaptive_request_is_rejected_as_a_request_error() {
        // `validate_adaptive` rejects every non-tran analysis
        // centrally; PAC inherits that rejection through
        // `run_bound` before any solve, mirroring the HB test.
        let root = package_unique_temp();
        let (circuit, period) = pac_rc_sine_circuit(false);
        let analysis = pac_test_analysis(period);
        let direct = validate_adaptive(true, &analysis).unwrap_err();
        assert_eq!(direct.kind(), SimulationErrorKind::Request);
        assert!(
            direct
                .message()
                .contains("adaptive is only supported for tran"),
            "{}",
            direct.message()
        );
        let error = run_bound_for_test(&root, &circuit, &analysis, AccuracyMode::Moderate, true)
            .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Request, "{error}");
        assert!(
            error
                .message()
                .contains("adaptive is only supported for tran"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// LTI RC low-pass (R = 1 k, C = 1 uF) with a 1 kHz LO sine
    /// (`VLO`, period 1 ms) and TWO distinct probes: a voltage
    /// source `VPROBE` in series between the LO node and the
    /// network input, and a zero-DC current source `IPROBE` at the
    /// output node. The circuit is LTI, so every `k != 0` sideband
    /// must vanish per probe, and each probe's `k = 0` column must
    /// reproduce an independent single-probe PAC run.
    fn pxf_rc_two_probe_circuit() -> (Circuit, f64) {
        let period = 1.0e-3;
        let mut circuit = Circuit::new();
        let lo = circuit.node("lo");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VLO",
            lo,
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.voltage_source("VPROBE", lo, input, 0.0);
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.capacitor("C1", output, ground, 1.0e-6);
        circuit.current_source("IPROBE", output, ground, 0.0);
        (circuit, period)
    }

    fn pxf_test_analysis(period: f64) -> Analysis {
        pxf_test_analysis_for(period, vec!["VPROBE".to_string(), "IPROBE".to_string()])
    }

    fn pxf_test_analysis_for(period: f64, input_sources: Vec<String>) -> Analysis {
        Analysis::Pxf {
            period,
            harmonics: 1,
            input_sources,
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 0,
            autonomous: false,
        }
    }

    fn endpoint_pxf_block() -> PxfSummary {
        PxfSummary {
            period: 1e-3,
            harmonics: 1,
            samples_per_period: 9,
            input_sources: vec!["VPROBE".to_string(), "IPROBE".to_string()],
            points: 2,
            residual_ratio: 0.5,
            tail_ratio: 0.25,
            hb_newton_iterations: 3,
            hb_residual_ratio: 0.125,
            hb_tail_ratio: 0.0625,
            trajectory: PacTrajectory::Hb,
            trajectory_phase_time: 0.0,
            pss_period_evaluations: 0,
        }
    }

    #[test]
    fn pxf_identity_folds_all_fields_incl_ordered_probe_list() {
        let variant = |period: f64,
                       harmonics: usize,
                       input_sources: &[&str],
                       start_frequency: f64,
                       stop_frequency: f64,
                       points: usize| {
            Analysis::Pxf {
                period,
                harmonics,
                input_sources: input_sources.iter().map(|s| s.to_string()).collect(),
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps: 0,
                autonomous: false,
            }
        };
        let both = ["VPROBE", "IPROBE"];
        let analysis = variant(1e-3, 1, &both, 300.0, 1700.0, 2);
        assert_eq!(analysis.name(), "pxf");
        // The exact fold: every stored field, with the probe list
        // length-prefixed (see `pxf_identity_sources`), and nothing
        // derived (no frequency list, no sample count).
        assert_eq!(
            analysis.identity_text(),
            "analysis: pxf period=0.001 harmonics=1 inputs=[6:VPROBE,6:IPROBE] \
             start=300 stop=1700 points=2\n"
        );
        assert!(!analysis.identity_text().contains("frequencies"));
        assert!(!analysis.identity_text().contains("samples"));

        // Each field differing folds differently (hence hashes to a
        // different run id): period, harmonics, probe content,
        // probe ORDER, probe count, probe name, and the sweep
        // fields. The identical analysis folds alike.
        let others = [
            variant(2e-3, 1, &both, 300.0, 1700.0, 2),
            variant(1e-3, 2, &both, 300.0, 1700.0, 2),
            variant(1e-3, 1, &["IPROBE", "VPROBE"], 300.0, 1700.0, 2),
            variant(1e-3, 1, &["VPROBE"], 300.0, 1700.0, 2),
            variant(1e-3, 1, &["VPROBE", "IPROBE", "VLO"], 300.0, 1700.0, 2),
            variant(1e-3, 1, &["VPROBE", "IPROB"], 300.0, 1700.0, 2),
            variant(1e-3, 1, &both, 301.0, 1700.0, 2),
            variant(1e-3, 1, &both, 300.0, 1701.0, 2),
            variant(1e-3, 1, &both, 300.0, 1700.0, 3),
        ];
        let base = "model-package: open_demo_level1\n";
        let run = |text: &str| run_identity("pxfrc", "pxf", &format!("{base}{text}"));
        for other in &others {
            assert_ne!(analysis.identity_text(), other.identity_text(), "{other:?}");
            assert_ne!(
                run(&analysis.identity_text()),
                run(&other.identity_text()),
                "{other:?}"
            );
        }
        assert_eq!(analysis.identity_text(), analysis.identity_text());
        // The length-prefixed encoding is injective where a plain
        // comma join would conflate lists: names may contain the
        // separator, digits, or colons without ambiguity, and the
        // empty list differs from a single empty entry.
        let lists: Vec<Vec<&str>> = vec![
            vec!["A,B", "C"],
            vec!["A", "B,C"],
            vec!["A", "BC"],
            vec!["AB", "C"],
            vec!["1:A"],
            vec!["A"],
            vec![],
            vec![""],
        ];
        let encoded: Vec<String> = lists
            .iter()
            .map(|list| {
                pxf_identity_sources(&list.iter().map(|s| s.to_string()).collect::<Vec<_>>())
            })
            .collect();
        for index in 0..encoded.len() {
            for later in index + 1..encoded.len() {
                assert_ne!(
                    encoded[index], encoded[later],
                    "{:?} vs {:?}",
                    lists[index], lists[later]
                );
            }
        }
        // PXF does not collide with PAC at the same fields.
        assert_ne!(
            analysis.identity_text(),
            pac_test_analysis_for(1e-3, "VPROBE").identity_text()
        );

        // The builder mirrors `pac()`: same defaults, PXF analysis
        // only, generic setters chain onto it, and an empty probe
        // list is carried as the empty list (there is no default
        // probe to fill in; the core validation rejects it).
        let request = SimulationRequest::pxf(
            "pxfrc",
            1e-3,
            1,
            vec!["VPROBE".to_string(), "IPROBE".to_string()],
            300.0,
            1700.0,
            2,
            0,
            false,
        );
        assert_eq!(request.schematic_name, "pxfrc");
        assert_eq!(request.analysis, analysis);
        assert_eq!(request.device_package, DEFAULT_DEVICE_PACKAGE);
        assert_eq!(request.model_package, DEFAULT_MODEL_PACKAGE);
        assert!(!request.persist);
        assert_eq!(request.solver, SolverKind::SparseLu);
        assert!(!request.adaptive);
        assert_eq!(request.temperature_k, None);
        assert!(request.with_persist(true).persist);
        let empty =
            SimulationRequest::pxf("pxfrc", 1e-3, 1, Vec::new(), 300.0, 1700.0, 2, 0, false);
        assert_eq!(empty.analysis, variant(1e-3, 1, &[], 300.0, 1700.0, 2));
    }

    #[test]
    fn pxf_json_block_is_absent_from_legacy_summaries_and_present_for_pxf() {
        // `endpoint_test_summary` carries `pxf: None`, exactly as
        // every non-PXF run_bound arm does, so legacy shapes emit
        // no pxf block (legacy JSON byte-identical).
        let op = endpoint_test_summary("op", None, None);
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let tran = endpoint_test_summary("tran", None, Some(sweep()));
        let pss = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep()));
        let mut hb = endpoint_test_summary("hb", None, Some(sweep()));
        hb.hb = Some(endpoint_hb_block());
        let mut pac = endpoint_test_summary("pac", None, Some(sweep()));
        pac.pac = Some(endpoint_pac_block());
        for summary in [&op, &tran, &pss, &hb, &pac] {
            assert!(
                !summary.to_json().contains("\"pxf\":{"),
                "legacy {} JSON gained a pxf block: {}",
                summary.analysis(),
                summary.to_json()
            );
            assert!(summary.pxf().is_none());
        }
        // The op shape is pinned byte-for-byte at its legacy form
        // (unmodified by the pxf block), as in the PAC pin.
        assert_eq!(
            op.to_json(),
            "{\"analysis\":\"op\",\"runId\":\"endpoint-test\",\"accuracy\":\
             {\"mode\":\"moderate\",\"reltol\":1.00000e-6,\"abstol\":1.00000e-9,\
             \"vntol\":1.00000e-9,\"maxIterations\":200},\"iterations\":0,\
             \"converged\":true,\"solver\":\"dense\",\"nodeVoltages\":[]}"
        );

        // A PXF summary emits exactly one pxf block, with the
        // PAC-style key naming and the probe list as an array.
        let mut pxf = endpoint_test_summary("pxf", None, Some(sweep()));
        pxf.pxf = Some(endpoint_pxf_block());
        let json = pxf.to_json();
        assert!(
            json.contains(
                "\"pxf\":{\"period\":0.001,\"harmonics\":1,\"samplesPerPeriod\":9,\
                 \"inputSources\":[\"VPROBE\",\"IPROBE\"],\"points\":2,\
                 \"residualRatio\":0.5,\"tailRatio\":0.25,\
                 \"hbNewtonIterations\":3,\"hbResidualRatio\":0.125,\"hbTailRatio\":0.0625}"
            ),
            "{json}"
        );
        assert!(!json.contains("\"pac\":{"), "{json}");
        let counters = pxf.pxf().expect("pxf counters");
        assert_eq!(
            counters.input_sources,
            vec!["VPROBE".to_string(), "IPROBE".to_string()]
        );
        assert_eq!(counters.points, 2);
    }

    #[test]
    fn pxf_resolve_checks_each_probe_without_defaulting() {
        let (circuit, period) = pxf_rc_two_probe_circuit();
        // An explicit valid probe list is kept unchanged (no
        // defaulting, no reordering).
        assert_eq!(
            pxf_test_analysis(period).resolve(&circuit).unwrap(),
            pxf_test_analysis(period)
        );
        // The empty list passes resolve unchanged: there is no
        // default probe, and the core PXF validation rejects the
        // empty list by name at run time (see the run_bound
        // rejection test).
        let empty = pxf_test_analysis_for(period, Vec::new());
        assert_eq!(empty.resolve(&circuit).unwrap(), empty);
        // A blank entry likewise passes resolve (no first-source
        // default fills it); the core validation names it.
        let blank = pxf_test_analysis_for(period, vec![String::new()]);
        assert_eq!(blank.resolve(&circuit).unwrap(), blank);
        // Unknown and non-source names are named runtime errors in
        // the PAC/noise voice, checked per source.
        for (sources, unknown) in [
            (vec!["VPROBE".to_string(), "NOPE".to_string()], "NOPE"),
            (vec!["R1".to_string()], "R1"),
        ] {
            let error = pxf_test_analysis_for(period, sources)
                .resolve(&circuit)
                .unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
            assert_eq!(
                error.message(),
                format!("unknown independent source '{unknown}'")
            );
        }
    }

    #[test]
    fn pxf_run_bound_two_probe_lti_matches_independent_pac_and_persists_full_contract() {
        let root = package_unique_temp();
        ProjectStore::create(
            &root,
            "pxf-demo",
            icstudio_project::ObjectId::new(0x2222_3333_4444_5555, 0x6666_7777_8888_9999),
        )
        .unwrap();
        let (circuit, period) = pxf_rc_two_probe_circuit();
        // Independent single-probe PAC runs on the same circuit:
        // each probe's PXF `k = 0` column must reproduce its PAC
        // run. Same HB trajectory, same block systems, same RHS —
        // the magnitudes are compared bitwise below (the core
        // re-solves the identical system per probe/frequency).
        let pac_v = run_bound_for_test(
            &root,
            &circuit,
            &pac_test_analysis_for(period, "VPROBE"),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        let pac_i = run_bound_for_test(
            &root,
            &circuit,
            &pac_test_analysis_for(period, "IPROBE"),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        let preview_values = |summary: &SimulationSummary, name: &str| -> Vec<f64> {
            summary
                .sweep()
                .expect("pac sweep")
                .signals
                .iter()
                .find(|signal| signal.name == name)
                .unwrap_or_else(|| panic!("missing preview signal {name}"))
                .preview
                .iter()
                .map(|&(_, value)| value)
                .collect()
        };

        let analysis = pxf_test_analysis(period);
        let summary = run_bound(
            &root,
            &circuit,
            "pxf-canonical",
            "pxfrc",
            "open_demo_level1",
            &analysis,
            AccuracyMode::Moderate,
            true,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        println!("pxf summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "pxf");
        assert!(summary.pac().is_none());
        assert!(summary.hb().is_none());
        assert!(summary.pss().is_none());
        assert!(summary.noise().is_none());
        let counters = summary.pxf().expect("pxf counters");
        assert!((counters.period - period).abs() <= 1e-12 * period);
        assert_eq!(counters.harmonics, 1);
        assert_eq!(
            counters.samples_per_period,
            3 * (2 * counters.harmonics + 1)
        );
        assert_eq!(
            counters.input_sources,
            vec!["VPROBE".to_string(), "IPROBE".to_string()]
        );
        assert_eq!(counters.points, 2);
        assert!(counters.residual_ratio <= 1.0, "{counters:?}");
        assert!(counters.hb_residual_ratio <= 1.0, "{counters:?}");
        assert!(
            counters.hb_newton_iterations >= 1,
            "hb trajectory must have iterated: {counters:?}"
        );
        assert_eq!(
            summary.iterations(),
            counters.hb_newton_iterations,
            "summary iterations must be the HB Newton count"
        );

        let json = summary.to_json();
        assert!(json.contains("\"analysis\":\"pxf\""), "{json}");
        assert!(json.contains("\"pxf\":{\"period\":"), "{json}");
        assert!(
            json.contains("\"inputSources\":[\"VPROBE\",\"IPROBE\"]"),
            "{json}"
        );
        assert!(json.contains("\"points\":2"), "{json}");
        assert!(json.contains("\"hbNewtonIterations\":"), "{json}");
        assert!(!json.contains("\"pac\":{"), "{json}");
        assert!(!json.contains("\"hb\":{"), "{json}");

        // The summary sweep is the FIRST probe's k=0 preview only:
        // three `<node>|mag|` signals (no probe segment, no
        // sideband) under the voltage probe's unit, bitwise equal
        // to the independent VPROBE PAC preview.
        let sweep = summary.sweep().expect("pxf sweep");
        assert_eq!(sweep.points, 2);
        assert_eq!(sweep.start, 300.0);
        assert_eq!(sweep.stop, 1700.0);
        let names: Vec<&str> = sweep.signals.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["lo|mag|", "in|mag|", "out|mag|"]);
        for signal in &sweep.signals {
            assert_eq!(signal.samples, 2);
            assert_eq!(signal.unit, "V", "{}", signal.name);
            assert!(!signal.name.contains("sb"), "{}", signal.name);
            assert_eq!(
                signal.preview.iter().map(|&(_, v)| v).collect::<Vec<_>>(),
                preview_values(&pac_v, &signal.name),
                "{} preview must equal the independent VPROBE PAC run",
                signal.name
            );
        }

        // Persisted: the full contract — every probe x non-ground
        // node x sideband (`sb+0` included), ground excluded, the
        // probe segment the resolved bound element name, units
        // per probe (V for VPROBE, V/A for IPROBE), over the
        // input-frequency axis.
        assert_eq!(summary.persisted_run(), Some(summary.run_id()));
        let stored = ResultStore::open(&results_root(&root).join(summary.run_id())).unwrap();
        assert_eq!(stored.manifest().analysis, "pxf");
        assert_eq!(stored.manifest().run_id, summary.run_id());
        assert_eq!(stored.signals().len(), 18);
        for probe in ["VPROBE", "IPROBE"] {
            for node in ["lo", "in", "out"] {
                for offset in ["sb-1", "sb+0", "sb+1"] {
                    let name = format!("{probe}|{node}|{offset}|mag|");
                    assert!(stored.signals().contains_key(&name), "missing {name}");
                }
            }
            assert!(
                !stored
                    .signals()
                    .contains_key(&format!("{probe}|0|sb+0|mag|"))
            );
        }
        for signal in stored.signals().values() {
            let expected_unit = if signal.name.starts_with("VPROBE|") {
                "V"
            } else if signal.name.starts_with("IPROBE|") {
                "V/A"
            } else {
                panic!("unexpected probe segment in {}", signal.name);
            };
            assert_eq!(signal.unit, expected_unit, "{}", signal.name);
            assert_eq!(signal.axis, vec![300.0, 1700.0], "{}", signal.name);
            assert_eq!(signal.values.len(), 2, "{}", signal.name);
            assert!(
                signal.values.iter().all(|v| v.is_finite()),
                "{}",
                signal.name
            );
        }
        // Per-probe `k = 0` columns bitwise equal the independent
        // PAC runs, and the LTI `k != 0` sidebands vanish per
        // probe relative to that probe's carrier.
        for (probe, pac) in [("VPROBE", &pac_v), ("IPROBE", &pac_i)] {
            let carrier = stored
                .signals()
                .iter()
                .filter(|(name, _)| name.starts_with(&format!("{probe}|")))
                .flat_map(|(_, signal)| signal.values.iter().copied())
                .fold(0.0, f64::max);
            assert!(carrier > 0.0, "{probe} carrier suspiciously small");
            let mut worst_sideband_rel = 0.0f64;
            for node in ["lo", "in", "out"] {
                let k0 = format!("{probe}|{node}|sb+0|mag|");
                assert_eq!(
                    stored.signals()[&k0].values,
                    preview_values(pac, &format!("{node}|mag|")),
                    "{k0} must equal the independent PAC run for {probe}"
                );
                for offset in ["sb-1", "sb+1"] {
                    let name = format!("{probe}|{node}|{offset}|mag|");
                    for value in &stored.signals()[&name].values {
                        worst_sideband_rel = worst_sideband_rel.max(value / carrier);
                    }
                }
            }
            println!(
                "pxf persisted {probe}: worst |k!=0|/carrier = {worst_sideband_rel:e}; \
                 carrier = {carrier:e}"
            );
            assert!(
                worst_sideband_rel <= 1e-12,
                "LTI sidebands should vanish per probe ({probe}), got {worst_sideband_rel:e}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pxf_first_k0_node_magnitude_is_the_first_probe_first_frequency_sample_via_run_bound() {
        // The LTI two-probe PXF fixture (`pxf_rc_two_probe_circuit` /
        // `pxf_test_analysis`: probes VPROBE then IPROBE, R = 1 k,
        // C = 1 uF, input frequencies 300..1700 Hz over two points,
        // so the first input frequency is the 300 Hz start). For
        // this LTI circuit the first probe's `k = 0` column
        // reproduces the independent single-probe PAC run for
        // VPROBE, and its analytic magnitude at the out node at
        // 300 Hz is `1 / sqrt(1 + (f_start/fc)^2)` with
        // fc = 159.15... Hz (the `pac_k0_node_magnitude` test's
        // analytic pin, band 1e-6 for the 1e-12 S gmin shunt).
        // The summary preview is first-probe only by the landed
        // contract (`pxf_k0_summary`): the helper must equal the
        // VPROBE PAC first sample and differ from the IPROBE PAC
        // first sample (a 1 A drive at out, so its magnitude is the
        // ~468-ohm parallel impedance, orders away from ~0.468).
        const BAND: f64 = 1.0e-6;
        let root = package_unique_temp();
        let (circuit, period) = pxf_rc_two_probe_circuit();
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &pxf_test_analysis(period),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("pxf summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "pxf");
        assert!(summary.pxf().is_some());
        assert_eq!(
            summary.pxf().expect("pxf counters").input_sources,
            vec!["VPROBE".to_string(), "IPROBE".to_string()]
        );
        let sweep = summary.sweep().expect("pxf sweep");
        assert_eq!(sweep.points, 2, "two-point input sweep");
        assert_eq!(sweep.start, 300.0, "first input frequency is the start");
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "out|mag|")
            .expect("out first-probe k=0 magnitude signal");
        assert_eq!(signal.samples, 2, "multi-point preview by design");
        assert_eq!(signal.preview[0].0, 300.0, "preview[0] axis is the start");
        assert_eq!(signal.preview[0].1, signal.first);

        // Independent single-probe PAC runs pin the probe identity:
        // the preview (and therefore the helper) is VPROBE's column
        // bitwise, and is not IPROBE's column.
        let pac_v = run_bound_for_test(
            &root,
            &circuit,
            &pac_test_analysis_for(period, "VPROBE"),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        let pac_i = run_bound_for_test(
            &root,
            &circuit,
            &pac_test_analysis_for(period, "IPROBE"),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();

        let magnitude = pxf_first_k0_node_magnitude(&summary, "out").unwrap();
        assert_eq!(magnitude, signal.first);
        assert_eq!(magnitude, signal.preview[0].1);
        assert_eq!(magnitude, pac_k0_node_magnitude(&pac_v, "out").unwrap());
        let second = pac_k0_node_magnitude(&pac_i, "out").unwrap();
        println!("pxf first-probe k=0 magnitude {magnitude}, second probe {second}");
        assert_ne!(magnitude, second, "preview is first-probe only");
        assert!(
            (magnitude - second).abs() > 1.0,
            "first-probe {magnitude} vs second-probe {second} must differ materially"
        );
        let cutoff = 1.0 / (2.0 * std::f64::consts::PI * 1e-3);
        let expected = 1.0 / (1.0 + (300.0 / cutoff).powi(2)).sqrt();
        assert!(
            (magnitude - expected).abs() <= BAND,
            "analytic first-probe k=0 magnitude at start_frequency {magnitude} vs {expected}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pxf_first_k0_node_magnitude_names_no_pxf_missing_node_empty_and_non_finite() {
        const NO_PXF: &str = "summary has no PXF sweep traces for analysis";
        const REQUIRES: &str = "pxf first-probe k=0 node magnitude requires a PXF run summary";
        // An operating-point summary has node voltages but no sweep
        // and no PXF block: the named no-PXF-sweep error, never a
        // fallback to the OP voltage.
        let op = endpoint_test_summary("op", None, None);
        let error = pxf_first_k0_node_magnitude(&op, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), format!("{NO_PXF} 'op'; {REQUIRES}"));

        let times = vec![0.0, 1.0];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        // AC and PAC summaries carry `<node>|mag|` traces too, but
        // neither carries a PXF block: the strict PXF-block gate
        // refuses each by name, never falling back to the PAC
        // preview (whose first sample the PAC helper would read).
        let ac_signal = signal_summary("out|mag|", "V", &[1_000.0], &[0.5]);
        let ac_sweep = SweepSummary {
            points: 1,
            sampled: 1,
            start: 1_000.0,
            stop: 1_000.0,
            truncated: false,
            signals: vec![ac_signal],
        };
        let ac = endpoint_test_summary("ac", None, Some(ac_sweep));
        let error = pxf_first_k0_node_magnitude(&ac, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PXF} 'ac'; {REQUIRES}"));
        let mut pac = endpoint_test_summary("pac", None, Some(sweep()));
        pac.pac = Some(endpoint_pac_block());
        let error = pxf_first_k0_node_magnitude(&pac, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(error.message(), format!("{NO_PXF} 'pac'; {REQUIRES}"));

        // A pxf-named summary with neither block nor sweep, one with
        // a block but no sweep, and one with a sweep but no block,
        // are likewise refused.
        let bare = endpoint_test_summary("pxf", None, None);
        let error = pxf_first_k0_node_magnitude(&bare, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PXF} 'pxf'; {REQUIRES}"));
        let mut block_only = endpoint_test_summary("pxf", None, None);
        block_only.pxf = Some(endpoint_pxf_block());
        let error = pxf_first_k0_node_magnitude(&block_only, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PXF} 'pxf'; {REQUIRES}"));
        let sweep_only = endpoint_test_summary("pxf", None, Some(sweep()));
        let error = pxf_first_k0_node_magnitude(&sweep_only, "out").unwrap_err();
        assert_eq!(error.message(), format!("{NO_PXF} 'pxf'; {REQUIRES}"));

        // A valid multi-point PXF sweep: the first-probe
        // first-frequency sample, not the last and not a selection
        // among points.
        let valid_signal = signal_summary("out|mag|", "V", &[300.0, 1_700.0], &[0.5, 0.25]);
        assert_eq!(valid_signal.first, valid_signal.preview[0].1);
        assert_eq!(valid_signal.preview[0].0, 300.0);
        let valid_sweep = SweepSummary {
            points: 2,
            sampled: 2,
            start: 300.0,
            stop: 1_700.0,
            truncated: false,
            signals: vec![valid_signal],
        };
        let mut valid = endpoint_test_summary("pxf", None, Some(valid_sweep));
        valid.pxf = Some(endpoint_pxf_block());
        assert_eq!(pxf_first_k0_node_magnitude(&valid, "out").unwrap(), 0.5);

        // Missing node in an otherwise valid PXF sweep: the refusal
        // names the expected `<node>|mag|` magnitude lookup.
        let error = pxf_first_k0_node_magnitude(&valid, "nope").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "unknown node 'nope' in PXF sweep traces \
             (expected magnitude signal 'nope|mag|')"
        );

        // A plainly named trace is not a magnitude signal: only
        // `<node>|mag|` counts, so a tran-shaped `out` trace under a
        // pxf block is still the named unknown-node refusal.
        let mut plain = endpoint_test_summary("pxf", None, Some(sweep()));
        plain.pxf = Some(endpoint_pxf_block());
        let error = pxf_first_k0_node_magnitude(&plain, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "unknown node 'out' in PXF sweep traces \
             (expected magnitude signal 'out|mag|')"
        );

        // Empty trace for the named node.
        let empty_signal = signal_summary("out|mag|", "V", &[], &[]);
        assert_eq!(empty_signal.samples, 0);
        let empty_sweep = SweepSummary {
            points: 0,
            sampled: 0,
            start: 0.0,
            stop: 0.0,
            truncated: false,
            signals: vec![empty_signal],
        };
        let mut empty = endpoint_test_summary("pxf", None, Some(empty_sweep));
        empty.pxf = Some(endpoint_pxf_block());
        let error = pxf_first_k0_node_magnitude(&empty, "out").unwrap_err();
        assert_eq!(
            error.message(),
            "PXF first-probe k=0 magnitude trace for node 'out' ('out|mag|') is empty"
        );

        // A non-finite first magnitude is a named error, never a
        // silently returned NaN (later samples stay finite here).
        let failed_signal = signal_summary("out|mag|", "V", &[300.0, 1_700.0], &[f64::NAN, 0.5]);
        assert!(failed_signal.first.is_nan());
        let failed_sweep = SweepSummary {
            points: 2,
            sampled: 2,
            start: 300.0,
            stop: 1_700.0,
            truncated: false,
            signals: vec![failed_signal],
        };
        let mut failed = endpoint_test_summary("pxf", None, Some(failed_sweep));
        failed.pxf = Some(endpoint_pxf_block());
        let error = pxf_first_k0_node_magnitude(&failed, "out").unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime);
        assert_eq!(
            error.message(),
            "PXF first-probe k=0 magnitude for node 'out' is a non-finite value NaN"
        );
    }

    #[test]
    fn pxf_named_core_rejections_surface_through_run_bound() {
        let root = package_unique_temp();
        let (circuit, period) = pxf_rc_two_probe_circuit();

        // Zero probes: no defaulting — the core validation names
        // the empty list (a runtime simulation error).
        let error = run_bound_for_test(
            &root,
            &circuit,
            &pxf_test_analysis_for(period, Vec::new()),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error
                .message()
                .contains("PXF input_sources must contain at least one probe source"),
            "{error}"
        );

        // Duplicate probe: both entries exist (resolve passes),
        // the core validation rejects the repeated column.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &pxf_test_analysis_for(period, vec!["VPROBE".to_string(), "VPROBE".to_string()]),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error.message().contains("duplicate probe 'VPROBE'"),
            "{error}"
        );

        // Unknown probe: the per-source bound-circuit resolution
        // (PAC-mirror) rejects it by name before any solve.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &pxf_test_analysis_for(period, vec!["VPROBE".to_string(), "NOPE".to_string()]),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert_eq!(error.message(), "unknown independent source 'NOPE'");

        // DC crossing at `f_in = f0` (the `k = -1` sideband sits
        // at DC), inherited from PAC through the shared core
        // frequency validation.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pxf {
                period,
                harmonics: 1,
                input_sources: vec!["VPROBE".to_string(), "IPROBE".to_string()],
                start_frequency: 1_000.0,
                stop_frequency: 1_000.0,
                points: 1,
                trajectory_steps: 0,
                autonomous: false,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(error.message().contains("crosses DC"), "{error}");
        assert!(error.message().contains("PXF"), "{error}");

        // Nine probes: a circuit with nine real probe sources, so
        // resolution passes and the core probe-count cap names
        // the refusal before any solve.
        let mut nine = Circuit::new();
        let lo = nine.node("lo");
        let output = nine.node("out");
        let ground = nine.ground();
        nine.voltage_waveform(
            "VLO",
            lo,
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        nine.resistor("R1", lo, output, 1_000.0);
        nine.capacitor("C1", output, ground, 1.0e-6);
        let nine_probes: Vec<String> = (1..=9usize)
            .map(|index| {
                let name = format!("IPROBE{index}");
                nine.current_source(&name, output, ground, 0.0);
                name
            })
            .collect();
        let error = run_bound_for_test(
            &root,
            &nine,
            &pxf_test_analysis_for(period, nine_probes),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error
                .message()
                .contains("PXF probe count 9 exceeds the cap 8"),
            "{error}"
        );

        // TOTAL work cap across probes (`probes * points *
        // block^3`): the 22-unknown PAC ladder at H = 10 (block
        // 462) with 8 probes x 3 points estimates
        // 24 * 462^3 ~= 2.37e9 block^3-units, over the 2.0e9 cap —
        // refused by name before any solve (the ladder is never
        // actually solved here), where a single PAC probe at the
        // same harmonics/points would fit comfortably. That is the
        // probes-multiply-the-work rule (no multi-RHS reuse).
        let mut ladder = Circuit::new();
        let ground = ladder.ground();
        let nodes: Vec<usize> = (1..=20usize)
            .map(|i| ladder.node(&format!("n{i}")))
            .collect();
        ladder.voltage_waveform(
            "VLO",
            nodes[0],
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        ladder.voltage_source("VPROBE", nodes[0], nodes[1], 0.0);
        for index in 1..=7usize {
            ladder.current_source(&format!("IP{index}"), nodes[0], ground, 0.0);
        }
        for (index, pair) in nodes.windows(2).enumerate() {
            ladder.resistor(&format!("R{}", index + 1), pair[0], pair[1], 1_000.0);
        }
        ladder.resistor("RL", nodes[19], ground, 1_000.0);
        let mut eight_probes = vec!["VPROBE".to_string()];
        eight_probes.extend((1..=7usize).map(|index| format!("IP{index}")));
        let error = run_bound_for_test(
            &root,
            &ladder,
            &Analysis::Pxf {
                period: 1e-3,
                harmonics: 10,
                input_sources: eight_probes,
                start_frequency: 300.0,
                stop_frequency: 1700.0,
                points: 3,
                trajectory_steps: 0,
                autonomous: false,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(error.message().contains("PXF work estimate"), "{error}");
        assert!(error.message().contains("8 probes x 3 points"), "{error}");
        assert!(
            error.message().contains("exceeds the cap 2000000000"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pxf_adaptive_request_is_rejected_as_a_request_error() {
        // `validate_adaptive` rejects every non-tran analysis
        // centrally; PXF inherits that rejection through
        // `run_bound` before any solve, mirroring PAC.
        let root = package_unique_temp();
        let (circuit, period) = pxf_rc_two_probe_circuit();
        let analysis = pxf_test_analysis(period);
        let direct = validate_adaptive(true, &analysis).unwrap_err();
        assert_eq!(direct.kind(), SimulationErrorKind::Request);
        assert!(
            direct
                .message()
                .contains("adaptive is only supported for tran"),
            "{}",
            direct.message()
        );
        let error = run_bound_for_test(&root, &circuit, &analysis, AccuracyMode::Moderate, true)
            .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Request, "{error}");
        assert!(
            error
                .message()
                .contains("adaptive is only supported for tran"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_pxf_pss_trajectory_identity_folds_only_when_steps_positive() {
        // `trajectory_steps == 0` (HB) is byte-identical to the
        // legacy folds pinned in the `pac_identity_*` / `pxf_identity_*`
        // tests; `> 0` appends exactly ` trajectory=pss steps=<n>`
        // after `points=<n>` and before the newline. `name()` is
        // unchanged on both.
        let pac_hb = Analysis::Pac {
            period: 1e-3,
            harmonics: 1,
            input_source: "VPROBE".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 0,
            autonomous: false,
        };
        let pac_pss = Analysis::Pac {
            period: 1e-3,
            harmonics: 1,
            input_source: "VPROBE".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 2_000,
            autonomous: false,
        };
        assert_eq!(pac_hb.name(), "pac");
        assert_eq!(pac_pss.name(), "pac");
        assert_eq!(
            pac_hb.identity_text(),
            "analysis: pac period=0.001 harmonics=1 input=VPROBE start=300 stop=1700 points=2\n"
        );
        assert_eq!(
            pac_pss.identity_text(),
            "analysis: pac period=0.001 harmonics=1 input=VPROBE start=300 stop=1700 \
             points=2 trajectory=pss steps=2000\n"
        );
        assert_ne!(pac_hb.identity_text(), pac_pss.identity_text());
        assert_eq!(pac_trajectory_identity(0), "");
        assert_eq!(pac_trajectory_identity(2_000), " trajectory=pss steps=2000");
        assert_eq!(pac_trajectory_for_steps(0), PacTrajectory::Hb);
        assert_eq!(
            pac_trajectory_for_steps(2_000),
            PacTrajectory::Pss {
                steps_per_period: 2_000
            }
        );

        let pxf_hb = Analysis::Pxf {
            period: 1e-3,
            harmonics: 1,
            input_sources: vec!["VPROBE".to_string(), "IPROBE".to_string()],
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 0,
            autonomous: false,
        };
        let pxf_pss = Analysis::Pxf {
            period: 1e-3,
            harmonics: 1,
            input_sources: vec!["VPROBE".to_string(), "IPROBE".to_string()],
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 2_000,
            autonomous: false,
        };
        assert_eq!(pxf_hb.name(), "pxf");
        assert_eq!(pxf_pss.name(), "pxf");
        assert_eq!(
            pxf_hb.identity_text(),
            "analysis: pxf period=0.001 harmonics=1 inputs=[6:VPROBE,6:IPROBE] \
             start=300 stop=1700 points=2\n"
        );
        assert_eq!(
            pxf_pss.identity_text(),
            "analysis: pxf period=0.001 harmonics=1 inputs=[6:VPROBE,6:IPROBE] \
             start=300 stop=1700 points=2 trajectory=pss steps=2000\n"
        );
        assert_ne!(pxf_hb.identity_text(), pxf_pss.identity_text());
        // PAC and PXF never collide, PSS folds included.
        assert_ne!(pac_pss.identity_text(), pxf_pss.identity_text());
        assert_ne!(pac_hb.identity_text(), pxf_hb.identity_text());
        // Different step counts fold differently (different run ids).
        let pac_pss_other = Analysis::Pac {
            period: 1e-3,
            harmonics: 1,
            input_source: "VPROBE".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 4_000,
            autonomous: false,
        };
        assert_ne!(pac_pss.identity_text(), pac_pss_other.identity_text());

        // The builders carry the trailing selection verbatim.
        let pac_request =
            SimulationRequest::pac("pacrc", 1e-3, 1, "VPROBE", 300.0, 1700.0, 2, 2_000, false);
        assert_eq!(pac_request.analysis, pac_pss);
        let pac_hb_request =
            SimulationRequest::pac("pacrc", 1e-3, 1, "VPROBE", 300.0, 1700.0, 2, 0, false);
        assert_eq!(pac_hb_request.analysis, pac_hb);
        let pxf_request = SimulationRequest::pxf(
            "pxfrc",
            1e-3,
            1,
            vec!["VPROBE".to_string(), "IPROBE".to_string()],
            300.0,
            1700.0,
            2,
            2_000,
            false,
        );
        assert_eq!(pxf_request.analysis, pxf_pss);
    }

    #[test]
    fn pac_pxf_pss_trajectory_json_keys_present_only_on_pss_path() {
        // HB blocks keep their exact legacy byte form (no trajectory
        // keys); PSS blocks append, after `hbTailRatio`,
        // `,"trajectory":"pss","trajectorySteps":<n>,` +
        // `"trajectoryPhaseTime":<t>,"pssPeriodEvaluations":<e>`.
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };

        let mut pac_hb = endpoint_test_summary("pac", None, Some(sweep()));
        pac_hb.pac = Some(endpoint_pac_block());
        let json = pac_hb.to_json();
        assert!(
            json.contains(
                "\"pac\":{\"period\":0.001,\"harmonics\":1,\"samplesPerPeriod\":9,\
                 \"inputSource\":\"VPROBE\",\"residualRatio\":0.5,\"tailRatio\":0.25,\
                 \"hbNewtonIterations\":3,\"hbResidualRatio\":0.125,\"hbTailRatio\":0.0625}"
            ),
            "{json}"
        );
        assert!(!json.contains("\"trajectory\""), "{json}");
        let counters = pac_hb.pac().expect("pac counters");
        assert_eq!(counters.trajectory, PacTrajectory::Hb);
        assert_eq!(counters.trajectory_phase_time, 0.0);
        assert_eq!(counters.pss_period_evaluations, 0);

        let mut pac_pss_block = endpoint_pac_block();
        pac_pss_block.trajectory = PacTrajectory::Pss {
            steps_per_period: 2_000,
        };
        pac_pss_block.trajectory_phase_time = 2.5e-4;
        pac_pss_block.pss_period_evaluations = 42;
        let mut pac_pss = endpoint_test_summary("pac", None, Some(sweep()));
        pac_pss.pac = Some(pac_pss_block);
        let json = pac_pss.to_json();
        assert!(
            json.contains(
                "\"pac\":{\"period\":0.001,\"harmonics\":1,\"samplesPerPeriod\":9,\
                 \"inputSource\":\"VPROBE\",\"residualRatio\":0.5,\"tailRatio\":0.25,\
                 \"hbNewtonIterations\":3,\"hbResidualRatio\":0.125,\"hbTailRatio\":0.0625,\
                 \"trajectory\":\"pss\",\"trajectorySteps\":2000,\
                 \"trajectoryPhaseTime\":0.00025,\"pssPeriodEvaluations\":42}"
            ),
            "{json}"
        );
        let counters = pac_pss.pac().expect("pac counters");
        assert_eq!(
            counters.trajectory,
            PacTrajectory::Pss {
                steps_per_period: 2_000
            }
        );
        assert_eq!(counters.trajectory_phase_time, 2.5e-4);
        assert_eq!(counters.pss_period_evaluations, 42);

        let mut pxf_hb = endpoint_test_summary("pxf", None, Some(sweep()));
        pxf_hb.pxf = Some(endpoint_pxf_block());
        let json = pxf_hb.to_json();
        assert!(
            json.contains(
                "\"pxf\":{\"period\":0.001,\"harmonics\":1,\"samplesPerPeriod\":9,\
                 \"inputSources\":[\"VPROBE\",\"IPROBE\"],\"points\":2,\
                 \"residualRatio\":0.5,\"tailRatio\":0.25,\
                 \"hbNewtonIterations\":3,\"hbResidualRatio\":0.125,\"hbTailRatio\":0.0625}"
            ),
            "{json}"
        );
        assert!(!json.contains("\"trajectory\""), "{json}");

        let mut pxf_pss_block = endpoint_pxf_block();
        pxf_pss_block.trajectory = PacTrajectory::Pss {
            steps_per_period: 2_000,
        };
        pxf_pss_block.trajectory_phase_time = 2.5e-4;
        pxf_pss_block.pss_period_evaluations = 42;
        let mut pxf_pss = endpoint_test_summary("pxf", None, Some(sweep()));
        pxf_pss.pxf = Some(pxf_pss_block);
        let json = pxf_pss.to_json();
        assert!(
            json.contains(
                "\"pxf\":{\"period\":0.001,\"harmonics\":1,\"samplesPerPeriod\":9,\
                 \"inputSources\":[\"VPROBE\",\"IPROBE\"],\"points\":2,\
                 \"residualRatio\":0.5,\"tailRatio\":0.25,\
                 \"hbNewtonIterations\":3,\"hbResidualRatio\":0.125,\"hbTailRatio\":0.0625,\
                 \"trajectory\":\"pss\",\"trajectorySteps\":2000,\
                 \"trajectoryPhaseTime\":0.00025,\"pssPeriodEvaluations\":42}"
            ),
            "{json}"
        );
        let counters = pxf_pss.pxf().expect("pxf counters");
        assert_eq!(
            counters.trajectory,
            PacTrajectory::Pss {
                steps_per_period: 2_000
            }
        );
        assert_eq!(counters.trajectory_phase_time, 2.5e-4);
        assert_eq!(counters.pss_period_evaluations, 42);
    }

    /// Diode-detector fixture of `tests/pac_pss_trajectory.rs` (the
    /// S6 shape): biased diode, `IPROBE` current probe at `out`.
    /// `pulse_lo` selects the periodic pulse LO (zero delay) the HB
    /// trajectory rejects; otherwise the sine LO. `probe_amplitude`
    /// `Some(a)` drives the probe with a sine at the S6 input
    /// frequency (the tran+DFT reference runs); `None` is the plain
    /// zero-DC probe the PAC/PXF runs drive with a unit phasor.
    const PAC_PSS_PERIOD: f64 = 1.0e-3;
    const PAC_PSS_F_IN: f64 = 1_125.0;

    fn pac_pss_diode_circuit(probe_amplitude: Option<f64>, pulse_lo: bool) -> Circuit {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        if pulse_lo {
            circuit.voltage_waveform(
                "V1",
                input,
                ground,
                crate::Waveform::Pulse {
                    initial: 0.7,
                    pulsed: 1.3,
                    delay: 0.0,
                    rise: 1.0e-5,
                    fall: 1.0e-5,
                    width: 4.8e-4,
                    period: PAC_PSS_PERIOD,
                },
            );
        } else {
            circuit.voltage_waveform(
                "V1",
                input,
                ground,
                crate::Waveform::Sine {
                    offset: 1.0,
                    amplitude: 0.3,
                    frequency: 1.0e3,
                    delay: 0.0,
                    damping: 0.0,
                },
            );
        }
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.diode("D1", output, ground, DiodeModel::default());
        circuit.resistor("R2", output, ground, 1_000.0);
        circuit.capacitor("C1", output, ground, 1.0e-7);
        match probe_amplitude {
            Some(amplitude) => {
                circuit.current_waveform(
                    "IPROBE",
                    output,
                    ground,
                    crate::Waveform::Sine {
                        offset: 0.0,
                        amplitude,
                        frequency: PAC_PSS_F_IN,
                        delay: 0.0,
                        damping: 0.0,
                    },
                );
            }
            None => {
                circuit.current_source("IPROBE", output, ground, 0.0);
            }
        }
        circuit
    }

    /// Tran+DFT sideband reference at `H = 5` (copied from
    /// `tests/pac_pss_trajectory.rs::tran_sidebands`, the S2/S6
    /// derivation: 8 settle + 8 window periods, per-unit probe
    /// phasor `-j * amplitude`).
    fn pac_pss_tran_sidebands(
        circuit: &Circuit,
        steps_per_period: usize,
        amplitude: f64,
    ) -> Vec<crate::Complex> {
        let harmonics = 5usize;
        let settle_periods = 8usize;
        let window_periods = 8usize;
        let h = PAC_PSS_PERIOD / steps_per_period as f64;
        let stop = (settle_periods + window_periods) as f64 * PAC_PSS_PERIOD;
        let solution = circuit.transient(h, stop).unwrap();
        let values = solution.trace("out").unwrap();
        let start = settle_periods * steps_per_period;
        let count = window_periods * steps_per_period;
        assert!(
            solution.times.len() > start + count,
            "tran grid too short: {} points, need {}",
            solution.times.len(),
            start + count + 1
        );
        let f0 = 1.0 / PAC_PSS_PERIOD;
        let probe_phasor = crate::Complex::new(0.0, -amplitude);
        let mut estimates = Vec::with_capacity(2 * harmonics + 1);
        for k in -(harmonics as i64)..=(harmonics as i64) {
            let nu = PAC_PSS_F_IN + k as f64 * f0;
            let frequency = nu.abs();
            let mut sum = crate::Complex::ZERO;
            for m in 0..count {
                let t = solution.times[start + m];
                sum = sum
                    + crate::Complex::polar(
                        values[start + m],
                        -2.0 * std::f64::consts::PI * frequency * t,
                    );
            }
            let coeff = sum * crate::Complex::real(2.0 / count as f64);
            estimates.push(if nu > 0.0 {
                coeff / probe_phasor
            } else {
                coeff.conj() / probe_phasor
            });
        }
        estimates
    }

    #[test]
    fn pac_pss_trajectory_run_bound_k0_matches_hb_within_s6_derived_band() {
        // Sine-LO diode fixture through `run_bound`: HB-trajectory
        // PAC (`trajectory_steps = 0`, Liberal, as in S6) vs PSS-
        // trajectory PAC (`trajectory_steps = 2000`, Moderate, so
        // the shooting tolerance does not plateau the step error),
        // single input frequency 1125 Hz, `H = 5`. The gate is the
        // S6-derived band at `k = 0`, copied unchanged from
        // `tests/pac_pss_trajectory.rs` (S2 derivation):
        // `B_0 = u_0 + d_0 + lin_0` with `u_0 = |X_{h/2} - X_h|`
        // (Richardson tran uncertainty, 2000 vs 4000 steps/period at
        // probe amplitude 1e-6 A), `d_0 = |HB_H5 - HB_H10|` at
        // `k = 0` (direct core runs, Liberal), and
        // `lin_0 = |X_{h/2}(A) - X_{h/2}(A/2)|`. Asserted on the
        // `k = 0` magnitudes the summary preview carries:
        // `| |PAC_PSS(2000)| - |PAC_HB5| | <= B_0`.
        let root = package_unique_temp();
        let circuit = pac_pss_diode_circuit(None, false);

        let amplitude = 1.0e-6;
        let tran_circuit = pac_pss_diode_circuit(Some(amplitude), false);
        let est_h = pac_pss_tran_sidebands(&tran_circuit, 2_000, amplitude);
        let est_h2 = pac_pss_tran_sidebands(&tran_circuit, 4_000, amplitude);
        let half_circuit = pac_pss_diode_circuit(Some(amplitude / 2.0), false);
        let est_half_h2 = pac_pss_tran_sidebands(&half_circuit, 4_000, amplitude / 2.0);
        let index0 = 5usize; // k = 0 in the -5..=5 estimate vector.
        let uncertainty = (est_h2[index0] - est_h[index0]).magnitude();
        let linearity = (est_half_h2[index0] - est_h2[index0]).magnitude();
        let hb_options = |harmonics: usize| PacOptions {
            period: PAC_PSS_PERIOD,
            harmonics,
            input_source: "IPROBE".to_string(),
            input_frequencies: vec![PAC_PSS_F_IN],
        };
        let hb5_direct = circuit
            .periodic_ac(&hb_options(5), AccuracyMode::Liberal)
            .unwrap();
        let hb10_direct = circuit
            .periodic_ac(&hb_options(10), AccuracyMode::Liberal)
            .unwrap();
        let truncation = (hb5_direct.value_at(0, 0, "out").unwrap()
            - hb10_direct.value_at(0, 0, "out").unwrap())
        .magnitude();
        let band = uncertainty + truncation + linearity;
        println!(
            "pac-pss sine band k=0: u={uncertainty:e} d={truncation:e} lin={linearity:e} \
             band={band:e}"
        );
        assert!(
            linearity <= uncertainty,
            "finite-amplitude effect {linearity:e} over Richardson uncertainty {uncertainty:e} \
             (S6 sanity premise)"
        );

        let pac_analysis = |trajectory_steps: usize| Analysis::Pac {
            period: PAC_PSS_PERIOD,
            harmonics: 5,
            input_source: "IPROBE".to_string(),
            start_frequency: PAC_PSS_F_IN,
            stop_frequency: PAC_PSS_F_IN,
            points: 1,
            trajectory_steps,
            autonomous: false,
        };
        let hb_summary = run_bound_for_test(
            &root,
            &circuit,
            &pac_analysis(0),
            AccuracyMode::Liberal,
            false,
        )
        .unwrap();
        let hb_counters = hb_summary.pac().expect("hb pac counters");
        assert_eq!(hb_counters.trajectory, PacTrajectory::Hb);
        assert_eq!(hb_counters.trajectory_phase_time, 0.0);
        assert_eq!(hb_counters.pss_period_evaluations, 0);
        assert!(!hb_summary.to_json().contains("\"trajectory\""));
        let hb_k0 = pac_k0_node_magnitude(&hb_summary, "out").unwrap();
        assert_eq!(
            hb_k0,
            hb5_direct.value_at(0, 0, "out").unwrap().magnitude(),
            "run_bound HB k=0 must reproduce the direct periodic_ac k=0"
        );

        let pss_summary = run_bound_for_test(
            &root,
            &circuit,
            &pac_analysis(2_000),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("pac-pss sine summary: {}", pss_summary.to_json());
        let counters = pss_summary.pac().expect("pss pac counters");
        assert_eq!(
            counters.trajectory,
            PacTrajectory::Pss {
                steps_per_period: 2_000
            }
        );
        assert_eq!(counters.trajectory_phase_time, 0.0);
        assert!(counters.pss_period_evaluations > 0, "{counters:?}");
        assert_eq!(counters.samples_per_period, 2_000);
        assert_eq!(counters.hb_tail_ratio, 0.0, "PSS path: no HB tail");
        assert!(counters.residual_ratio <= 1.0, "{counters:?}");
        assert!(counters.hb_residual_ratio <= 1.0, "{counters:?}");
        assert_eq!(
            pss_summary.iterations(),
            counters.hb_newton_iterations,
            "iterations remains the trajectory (shooting) count"
        );
        assert!(
            pss_summary.to_json().contains(
                "\"trajectory\":\"pss\",\"trajectorySteps\":2000,\
                 \"trajectoryPhaseTime\":0,\"pssPeriodEvaluations\":"
            ),
            "{}",
            pss_summary.to_json()
        );
        let pss_k0 = pac_k0_node_magnitude(&pss_summary, "out").unwrap();
        let diff = (pss_k0 - hb_k0).abs();
        println!(
            "pac-pss sine k=0: |HB5|={hb_k0:e} |PSS2000|={pss_k0:e} diff={diff:e} \
             band={band:e} diff/band={:e}",
            diff / band
        );
        assert!(
            diff <= band,
            "S6-derived band gate at k=0: |PSS2000| vs |HB5| diff {diff:e} over band {band:e} \
             (u={uncertainty:e} + d={truncation:e} + lin={linearity:e})"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_pss_trajectory_pulse_lo_run_bound_finite_sidebands_hb_refused() {
        // Pulse-LO diode fixture through `run_bound` (the S6c
        // capability): the HB trajectory refuses the pulse LO by
        // name, while `trajectory_steps = 2000` produces finite
        // sidebands in the persisted contract.
        let root = package_unique_temp();
        ProjectStore::create(
            &root,
            "pac-pss-demo",
            icstudio_project::ObjectId::new(0x3333_4444_5555_6666, 0x7777_8888_9999_aaaa),
        )
        .unwrap();
        let circuit = pac_pss_diode_circuit(None, true);
        let pac_analysis = |trajectory_steps: usize| Analysis::Pac {
            period: PAC_PSS_PERIOD,
            harmonics: 5,
            input_source: "IPROBE".to_string(),
            start_frequency: PAC_PSS_F_IN,
            stop_frequency: PAC_PSS_F_IN,
            points: 1,
            trajectory_steps,
            autonomous: false,
        };

        // HB-trajectory contrast: refused by name (the core HB
        // sine-only source rule naming the pulse source).
        let error = run_bound_for_test(
            &root,
            &circuit,
            &pac_analysis(0),
            AccuracyMode::Liberal,
            false,
        )
        .unwrap_err();
        println!("pac-pss pulse HB rejection (expected): {error}");
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(error.message().contains("pulse"), "{error}");

        let summary = run_bound(
            &root,
            &circuit,
            "pac-pss-canonical",
            "pacpss",
            "open_demo_level1",
            &pac_analysis(2_000),
            AccuracyMode::Moderate,
            true,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        println!("pac-pss pulse summary: {}", summary.to_json());
        let counters = summary.pac().expect("pss pac counters");
        assert_eq!(
            counters.trajectory,
            PacTrajectory::Pss {
                steps_per_period: 2_000
            }
        );
        assert_eq!(counters.trajectory_phase_time, 0.0);
        assert!(counters.pss_period_evaluations > 0, "{counters:?}");
        assert_eq!(counters.samples_per_period, 2_000);
        assert!(counters.residual_ratio <= 1.0, "{counters:?}");
        assert!(
            summary.to_json().contains(
                "\"trajectory\":\"pss\",\"trajectorySteps\":2000,\
                 \"trajectoryPhaseTime\":0,\"pssPeriodEvaluations\":"
            ),
            "{}",
            summary.to_json()
        );
        let k0 = pac_k0_node_magnitude(&summary, "out").unwrap();
        assert!(k0.is_finite() && k0 > 0.0, "carrier {k0:e}");

        // Persisted sidebands: every offset -5..=5 finite on `out`,
        // the carrier equal to the summary k=0 magnitude, and real
        // mixing present (a nonzero sideband).
        let stored = ResultStore::open(&results_root(&root).join(summary.run_id())).unwrap();
        let mut largest_nonzero = 0.0f64;
        for offset in -5i32..=5 {
            let name = format!("out|sb{offset:+}|mag|");
            let signal = stored
                .signals()
                .get(&name)
                .unwrap_or_else(|| panic!("missing persisted sideband {name}"));
            assert_eq!(signal.values.len(), 1, "{name}");
            let value = signal.values[0];
            assert!(value.is_finite(), "{name} = {value:e}");
            println!("pac-pss pulse {name} = {value:e}");
            if offset == 0 {
                assert_eq!(value, k0, "{name} must equal the summary k=0 magnitude");
            } else {
                largest_nonzero = largest_nonzero.max(value);
            }
        }
        assert!(
            largest_nonzero > 0.0,
            "pulse LO must mix: largest nonzero sideband {largest_nonzero:e}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pxf_pss_trajectory_two_probe_spot_equals_pac_pss_single_probe() {
        // Two-probe PXF about the PSS trajectory (2000 steps,
        // shared by both probes) vs an independent single-probe
        // PAC PSS run for the first probe, on the LTI two-probe RC
        // fixture: the first probe's `k = 0` preview columns must
        // agree at the S6 PXF-vs-PAC rounding band (1e-9 relative
        // to the carrier; the two runs recompute the deterministic
        // PSS trajectory independently).
        let root = package_unique_temp();
        let (circuit, period) = pxf_rc_two_probe_circuit();
        let pac_summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pac {
                period,
                harmonics: 1,
                input_source: "VPROBE".to_string(),
                start_frequency: 300.0,
                stop_frequency: 1700.0,
                points: 2,
                trajectory_steps: 2_000,
                autonomous: false,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        let pxf_summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pxf {
                period,
                harmonics: 1,
                input_sources: vec!["VPROBE".to_string(), "IPROBE".to_string()],
                start_frequency: 300.0,
                stop_frequency: 1700.0,
                points: 2,
                trajectory_steps: 2_000,
                autonomous: false,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("pxf-pss summary: {}", pxf_summary.to_json());
        assert_eq!(pxf_summary.analysis(), "pxf");
        let counters = pxf_summary.pxf().expect("pss pxf counters");
        assert_eq!(
            counters.trajectory,
            PacTrajectory::Pss {
                steps_per_period: 2_000
            }
        );
        assert_eq!(counters.trajectory_phase_time, 0.0);
        assert!(counters.pss_period_evaluations > 0, "{counters:?}");
        assert_eq!(counters.samples_per_period, 2_000);
        assert_eq!(counters.hb_tail_ratio, 0.0, "PSS path: no HB tail");
        assert_eq!(counters.input_sources, vec!["VPROBE", "IPROBE"]);
        assert_eq!(
            pxf_summary.iterations(),
            counters.hb_newton_iterations,
            "iterations remains the trajectory (shooting) count"
        );
        assert!(
            pxf_summary.to_json().contains(
                "\"trajectory\":\"pss\",\"trajectorySteps\":2000,\
                 \"trajectoryPhaseTime\":0,\"pssPeriodEvaluations\":"
            ),
            "{}",
            pxf_summary.to_json()
        );
        assert_eq!(
            pac_summary.pac().expect("pss pac counters").trajectory,
            PacTrajectory::Pss {
                steps_per_period: 2_000
            }
        );

        let preview_values = |summary: &SimulationSummary, name: &str| -> Vec<f64> {
            summary
                .sweep()
                .expect("sweep")
                .signals
                .iter()
                .find(|signal| signal.name == name)
                .unwrap_or_else(|| panic!("missing preview signal {name}"))
                .preview
                .iter()
                .map(|&(_, value)| value)
                .collect()
        };
        let pxf_sweep = pxf_summary.sweep().expect("pxf sweep");
        let carrier = pxf_sweep
            .signals
            .iter()
            .flat_map(|signal| signal.preview.iter().map(|&(_, value)| value))
            .fold(0.0f64, f64::max);
        assert!(carrier > 0.0, "carrier suspiciously small");
        let mut worst_rel = 0.0f64;
        for signal in &pxf_sweep.signals {
            let pac_values = preview_values(&pac_summary, &signal.name);
            assert_eq!(pac_values.len(), signal.preview.len(), "{}", signal.name);
            for (&(_, pxf_value), pac_value) in signal.preview.iter().zip(&pac_values) {
                worst_rel = worst_rel.max((pxf_value - pac_value).abs() / carrier);
            }
        }
        println!(
            "pxf-pss vs pac-pss spot equality: carrier={carrier:e} worst_rel={worst_rel:e} \
             (band 1e-9)"
        );
        assert!(
            worst_rel <= 1e-9,
            "PXF PSS first-probe preview must equal PAC PSS single-probe (worst rel {worst_rel:e})"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_pxf_pss_trajectory_named_step_rejections_and_adaptive_guard() {
        // The core caps surface through `run_bound` as named runtime
        // errors: steps below `4H + 1` (here `H = 1`, floor 5 —
        // both `steps = 1` and the boundary `steps = 4H = 4` refuse)
        // and steps above the `20_000` cap, for PAC and PXF alike.
        // The adaptive guard is unchanged: PSS-trajectory PAC/PXF
        // are still non-tran analyses.
        let root = package_unique_temp();
        let (pac_circuit, pac_period) = pac_rc_sine_circuit(false);
        let pac_at = |trajectory_steps: usize| Analysis::Pac {
            period: pac_period,
            harmonics: 1,
            input_source: "VPROBE".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps,
            autonomous: false,
        };
        for steps in [1usize, 4] {
            let error = run_bound_for_test(
                &root,
                &pac_circuit,
                &pac_at(steps),
                AccuracyMode::Moderate,
                false,
            )
            .unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
            assert!(
                error
                    .message()
                    .contains(&format!("steps_per_period {steps} is below the minimum 5")),
                "steps={steps}: {error}"
            );
        }
        let error = run_bound_for_test(
            &root,
            &pac_circuit,
            &pac_at(20_001),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error
                .message()
                .contains("steps_per_period 20001 exceeds the cap 20000"),
            "{error}"
        );

        let (pxf_circuit, pxf_period) = pxf_rc_two_probe_circuit();
        let pxf_at = |trajectory_steps: usize| Analysis::Pxf {
            period: pxf_period,
            harmonics: 1,
            input_sources: vec!["VPROBE".to_string(), "IPROBE".to_string()],
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps,
            autonomous: false,
        };
        for steps in [1usize, 4, 20_001] {
            let error = run_bound_for_test(
                &root,
                &pxf_circuit,
                &pxf_at(steps),
                AccuracyMode::Moderate,
                false,
            )
            .unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
            if steps == 20_001 {
                assert!(
                    error.message().contains("exceeds the cap 20000"),
                    "steps={steps}: {error}"
                );
            } else {
                assert!(
                    error
                        .message()
                        .contains(&format!("steps_per_period {steps} is below the minimum 5")),
                    "steps={steps}: {error}"
                );
            }
        }

        // The admitted floor itself (`steps = 4H + 1 = 5` for
        // `H = 1`): the cap admits it on the LTI RC fixture.
        let floor_summary = run_bound_for_test(
            &root,
            &pac_circuit,
            &pac_at(5),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        let floor_counters = floor_summary.pac().expect("floor pac counters");
        assert_eq!(
            floor_counters.trajectory,
            PacTrajectory::Pss {
                steps_per_period: 5
            }
        );
        assert_eq!(floor_counters.samples_per_period, 5);

        // Adaptive guard unchanged on the PSS path (both analyses).
        for analysis in [pac_at(2_000), pxf_at(2_000)] {
            let direct = validate_adaptive(true, &analysis).unwrap_err();
            assert_eq!(direct.kind(), SimulationErrorKind::Request);
            assert!(
                direct
                    .message()
                    .contains("adaptive is only supported for tran"),
                "{}",
                direct.message()
            );
            let (circuit, _period) = if analysis.name() == "pac" {
                (&pac_circuit, pac_period)
            } else {
                (&pxf_circuit, pxf_period)
            };
            let error = run_bound_for_test(&root, circuit, &analysis, AccuracyMode::Moderate, true)
                .unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Request, "{error}");
            assert!(
                error
                    .message()
                    .contains("adaptive is only supported for tran"),
                "{error}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    // --- Autonomous PAC/PXF/PNoise trajectory selection ---

    /// Period guess for the autonomous ring fixture (~8.5 ns
    /// crossing estimate; autonomous PSS re-estimates from its
    /// seed, so the guess need only be in bounds) — the
    /// `tests/pac_autonomous.rs` shape.
    const PAC_AUTONOMOUS_PERIOD_GUESS: f64 = 8.5e-9;
    /// Step count for the simulate-level autonomous gates (the
    /// core gate-5 refusal count; fast while above every floor
    /// used here).
    const PAC_AUTONOMOUS_STEPS: usize = 200;

    /// Three-inverter ring + one-shot kick + zero-DC `IPROBE`
    /// current probe at `n1` (mirrors
    /// `tests/pac_autonomous.rs::ring_oscillator(true, true)`):
    /// a voltage probe would pin a ring node, and the current
    /// probe's stored value is zero, so it participates in the
    /// trajectory exactly as the kick does on the seed only.
    fn pac_autonomous_ring_circuit() -> Circuit {
        fn nmos(lambda: f64) -> MosfetModel {
            MosfetModel {
                lambda,
                ..MosfetModel::nmos(0.4, 1.0e-3)
            }
        }
        fn pmos(lambda: f64) -> MosfetModel {
            MosfetModel {
                lambda,
                ..MosfetModel::pmos(0.4, 5.0e-4)
            }
        }
        fn inverter(
            circuit: &mut Circuit,
            stage: &str,
            input: usize,
            output: usize,
            vdd: usize,
            ground: usize,
        ) {
            circuit.mosfet(
                &format!("MN{stage}"),
                output,
                input,
                ground,
                ground,
                10.0,
                1.0,
                nmos(0.02),
            );
            circuit.mosfet(
                &format!("MP{stage}"),
                output,
                input,
                vdd,
                vdd,
                20.0,
                1.0,
                pmos(0.02),
            );
        }
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let ground = circuit.ground();
        let nodes = [circuit.node("n1"), circuit.node("n2"), circuit.node("n3")];
        circuit.voltage_source("VDD", vdd, ground, 2.0);
        inverter(&mut circuit, "1", nodes[0], nodes[1], vdd, ground);
        inverter(&mut circuit, "2", nodes[1], nodes[2], vdd, ground);
        inverter(&mut circuit, "3", nodes[2], nodes[0], vdd, ground);
        for (index, node) in nodes.iter().enumerate() {
            circuit.capacitor(&format!("CL{index}"), *node, ground, 10.0e-12);
        }
        circuit.current_source("KICK", nodes[0], ground, 0.0);
        for element in circuit.elements_mut() {
            if let Element::CurrentSource { name, waveform, .. } = element
                && name == "KICK"
            {
                *waveform = Some(crate::Waveform::Pulse {
                    initial: 0.0,
                    pulsed: 1.0e-4,
                    delay: 0.0,
                    rise: 0.0,
                    fall: 0.0,
                    width: 2.0e-9,
                    period: 0.0,
                });
            }
        }
        circuit.current_source("IPROBE", nodes[0], ground, 0.0);
        circuit
    }

    /// Standalone autonomous PSS period at `steps` with the
    /// fixture guess at Moderate accuracy — the reference the
    /// `run_bound` autonomous acquisition must reproduce exactly
    /// (`pac_trajectory_data` builds its
    /// `AutonomousPssOptions` from `..default()` the same way).
    fn pac_autonomous_standalone_period(circuit: &Circuit, steps: usize) -> f64 {
        let options = AutonomousPssOptions {
            initial_period: PAC_AUTONOMOUS_PERIOD_GUESS,
            steps_per_period: steps,
            ..AutonomousPssOptions::default()
        };
        let solution = circuit
            .periodic_steady_state_autonomous(&options, AccuracyMode::Moderate)
            .unwrap();
        println!(
            "standalone autonomous PSS steps={steps}: period={:e} shooting={} \
             evals={} residual={:e}",
            solution.period,
            solution.shooting_iterations,
            solution.period_evaluations,
            solution.residual_ratio
        );
        solution.period
    }

    #[test]
    fn pac_pxf_pnoise_autonomous_identity_folds_only_when_true_after_trajectory_steps() {
        // `autonomous == false` is byte-identical to the legacy
        // folds pinned by the `pac_identity_*` / `pxf_identity_*` /
        // `pnoise_identity_*` tests (unmodified below); `true`
        // appends exactly ` autonomous` AFTER the
        // trajectory-steps token and BEFORE the flicker/referral
        // tokens. Different step counts fold differently.
        assert_eq!(pac_autonomous_identity(false), "");
        assert_eq!(pac_autonomous_identity(true), " autonomous");
        assert_eq!(
            pac_trajectory_for(0, true),
            PacTrajectory::PssAutonomous {
                steps_per_period: 0
            }
        );
        assert_eq!(
            pac_trajectory_for(200, true),
            PacTrajectory::PssAutonomous {
                steps_per_period: 200
            }
        );
        assert_eq!(pac_trajectory_for(0, false), PacTrajectory::Hb);
        assert_eq!(
            pac_trajectory_for(200, false),
            PacTrajectory::Pss {
                steps_per_period: 200
            }
        );

        let pac = |steps: usize, autonomous: bool| Analysis::Pac {
            period: 1e-3,
            harmonics: 1,
            input_source: "VPROBE".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: steps,
            autonomous,
        };
        assert_eq!(pac(0, false).name(), "pac");
        assert_eq!(pac(0, true).name(), "pac");
        assert_eq!(
            pac(0, false).identity_text(),
            "analysis: pac period=0.001 harmonics=1 input=VPROBE \
             start=300 stop=1700 points=2\n"
        );
        assert_eq!(
            pac(2_000, false).identity_text(),
            "analysis: pac period=0.001 harmonics=1 input=VPROBE \
             start=300 stop=1700 points=2 trajectory=pss steps=2000\n"
        );
        assert_eq!(
            pac(2_000, true).identity_text(),
            "analysis: pac period=0.001 harmonics=1 input=VPROBE \
             start=300 stop=1700 points=2 trajectory=pss steps=2000 autonomous\n"
        );
        assert_eq!(
            pac(0, true).identity_text(),
            "analysis: pac period=0.001 harmonics=1 input=VPROBE \
             start=300 stop=1700 points=2 autonomous\n"
        );
        assert_ne!(
            pac(2_000, true).identity_text(),
            pac(2_000, false).identity_text()
        );
        assert_ne!(
            pac(2_000, true).identity_text(),
            pac(4_000, true).identity_text()
        );
        assert_eq!(
            SimulationRequest::pac("pacrc", 1e-3, 1, "VPROBE", 300.0, 1700.0, 2, 2_000, true)
                .analysis,
            pac(2_000, true)
        );

        let pxf = |steps: usize, autonomous: bool| Analysis::Pxf {
            period: 1e-3,
            harmonics: 1,
            input_sources: vec!["VPROBE".to_string(), "IPROBE".to_string()],
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: steps,
            autonomous,
        };
        assert_eq!(
            pxf(2_000, false).identity_text(),
            "analysis: pxf period=0.001 harmonics=1 inputs=[6:VPROBE,6:IPROBE] \
             start=300 stop=1700 points=2 trajectory=pss steps=2000\n"
        );
        assert_eq!(
            pxf(2_000, true).identity_text(),
            "analysis: pxf period=0.001 harmonics=1 inputs=[6:VPROBE,6:IPROBE] \
             start=300 stop=1700 points=2 trajectory=pss steps=2000 autonomous\n"
        );
        assert_eq!(
            SimulationRequest::pxf(
                "pxfrc",
                1e-3,
                1,
                vec!["VPROBE".to_string(), "IPROBE".to_string()],
                300.0,
                1700.0,
                2,
                2_000,
                true,
            )
            .analysis,
            pxf(2_000, true)
        );

        let pnoise =
            |steps: usize, autonomous: bool, probe: Option<&str>, kappa: i32| Analysis::Pnoise {
                period: 1e-3,
                harmonics: 1,
                output_node: "out".to_string(),
                start_frequency: 300.0,
                stop_frequency: 1700.0,
                points: 2,
                trajectory_steps: steps,
                input_source: probe.map(str::to_string),
                conversion_sideband: kappa,
                autonomous,
            };
        let flicker = " flicker kf=0.0000000000000000000000001 af=1 \
                       gamma=0.6666666666666666 cox=0.017265666234960002";
        assert_eq!(
            pnoise(0, false, None, 0).identity_text(),
            format!(
                "analysis: pnoise period=0.001 harmonics=1 output=out \
                 start=300 stop=1700 points=2{flicker}\n"
            )
        );
        assert_eq!(
            pnoise(2_000, false, None, 0).identity_text(),
            format!(
                "analysis: pnoise period=0.001 harmonics=1 output=out \
                 start=300 stop=1700 points=2 trajectory=pss steps=2000{flicker}\n"
            )
        );
        let autonomous_pnoise = pnoise(2_000, true, None, 0).identity_text();
        assert_eq!(
            autonomous_pnoise,
            format!(
                "analysis: pnoise period=0.001 harmonics=1 output=out \
                 start=300 stop=1700 points=2 trajectory=pss steps=2000 autonomous{flicker}\n"
            )
        );
        let autonomous_referral = pnoise(2_000, true, Some("IPROBE"), 1).identity_text();
        assert_eq!(
            autonomous_referral,
            format!(
                "analysis: pnoise period=0.001 harmonics=1 output=out \
                 start=300 stop=1700 points=2 trajectory=pss steps=2000 autonomous\
                 {flicker} input=IPROBE sb=1\n"
            )
        );
        // Position pin: steps token < autonomous < flicker < referral.
        let pos = |text: &str, needle: &str| text.find(needle).expect(needle);
        assert!(
            pos(&autonomous_referral, "steps=2000") < pos(&autonomous_referral, " autonomous")
                && pos(&autonomous_referral, " autonomous") < pos(&autonomous_referral, " flicker")
                && pos(&autonomous_referral, " flicker") < pos(&autonomous_referral, " input="),
            "{autonomous_referral}"
        );
        assert_ne!(
            pnoise(2_000, true, None, 0).identity_text(),
            pnoise(4_000, true, None, 0).identity_text()
        );
        assert_eq!(
            SimulationRequest::pnoise(
                "pnoiserc",
                1e-3,
                1,
                "out",
                300.0,
                1700.0,
                2,
                2_000,
                Some("IPROBE".to_string()),
                1,
                true,
            )
            .analysis,
            pnoise(2_000, true, Some("IPROBE"), 1)
        );
    }

    #[test]
    fn pac_autonomous_run_bound_period_echoes_solved_and_k0_matches_direct() {
        // E2E through `run_bound`: the summary period is the
        // SOLVED period (exactly the standalone autonomous PSS
        // period at the same guess/steps/accuracy, and the core
        // direct `periodic_ac_with_trajectory` period), JSON
        // carries it in the existing `period` field with
        // `"trajectory":"pss-autonomous"` and no new keys, and
        // the k=0 preview magnitude matches the direct core
        // solution within rel 1e-12.
        let root = package_unique_temp();
        let circuit = pac_autonomous_ring_circuit();
        let steps = PAC_AUTONOMOUS_STEPS;
        let standalone = pac_autonomous_standalone_period(&circuit, steps);
        let f = (1.0 / standalone) * 1.1;
        let analysis = Analysis::Pac {
            period: PAC_AUTONOMOUS_PERIOD_GUESS,
            harmonics: 5,
            input_source: "IPROBE".to_string(),
            start_frequency: f,
            stop_frequency: f,
            points: 1,
            trajectory_steps: steps,
            autonomous: true,
        };
        let summary =
            run_bound_for_test(&root, &circuit, &analysis, AccuracyMode::Moderate, false).unwrap();
        println!("pac-autonomous summary: {}", summary.to_json());
        let counters = summary.pac().expect("pac counters");
        assert_eq!(
            counters.trajectory,
            PacTrajectory::PssAutonomous {
                steps_per_period: steps
            }
        );
        assert_eq!(
            counters.period, standalone,
            "summary period is the solved period"
        );
        assert_eq!(counters.samples_per_period, steps);
        let json = summary.to_json();
        assert!(
            json.contains(&format!(
                "\"pac\":{{\"period\":{},",
                format_voltage(standalone)
            )),
            "JSON period field must carry the solved period: {json}"
        );
        assert!(
            json.contains(
                "\"trajectory\":\"pss-autonomous\",\"trajectorySteps\":200,\
                 \"trajectoryPhaseTime\":"
            ),
            "{json}"
        );
        let direct = circuit
            .periodic_ac_with_trajectory(
                &PacOptions {
                    period: PAC_AUTONOMOUS_PERIOD_GUESS,
                    harmonics: 5,
                    input_source: "IPROBE".to_string(),
                    input_frequencies: vec![f],
                },
                PacTrajectory::PssAutonomous {
                    steps_per_period: steps,
                },
                AccuracyMode::Moderate,
            )
            .unwrap();
        assert_eq!(direct.period, standalone);
        let via_summary = pac_k0_node_magnitude(&summary, "n1").unwrap();
        let via_direct = direct.value_at(0, 0, "n1").unwrap().magnitude();
        let rel = (via_summary - via_direct).abs() / via_direct;
        println!(
            "pac-autonomous k0 n1: summary={via_summary:e} direct={via_direct:e} rel={rel:e} \
             period={standalone:e} guess={PAC_AUTONOMOUS_PERIOD_GUESS:e} \
             rel_vs_guess={:e}",
            (standalone - PAC_AUTONOMOUS_PERIOD_GUESS).abs() / PAC_AUTONOMOUS_PERIOD_GUESS
        );
        assert!(via_summary.is_finite() && via_summary > 0.0);
        assert!(rel <= 1e-12, "run_bound vs direct core k0 rel {rel:e}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pxf_autonomous_k0_matches_pac_autonomous() {
        // PXF (single probe) k=0 equals PAC at the same probe,
        // frequency, steps, and guess through `run_bound` (the
        // core gate-4 identity, band rel 1e-12 here measured).
        let root = package_unique_temp();
        let circuit = pac_autonomous_ring_circuit();
        let steps = PAC_AUTONOMOUS_STEPS;
        let standalone = pac_autonomous_standalone_period(&circuit, steps);
        let f = (1.0 / standalone) * 1.1;
        let pac_summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pac {
                period: PAC_AUTONOMOUS_PERIOD_GUESS,
                harmonics: 5,
                input_source: "IPROBE".to_string(),
                start_frequency: f,
                stop_frequency: f,
                points: 1,
                trajectory_steps: steps,
                autonomous: true,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        let pxf_summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pxf {
                period: PAC_AUTONOMOUS_PERIOD_GUESS,
                harmonics: 5,
                input_sources: vec!["IPROBE".to_string()],
                start_frequency: f,
                stop_frequency: f,
                points: 1,
                trajectory_steps: steps,
                autonomous: true,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("pxf-autonomous summary: {}", pxf_summary.to_json());
        let counters = pxf_summary.pxf().expect("pxf counters");
        assert_eq!(
            counters.trajectory,
            PacTrajectory::PssAutonomous {
                steps_per_period: steps
            }
        );
        assert_eq!(counters.period, standalone);
        assert!(
            pxf_summary
                .to_json()
                .contains("\"trajectory\":\"pss-autonomous\"")
        );
        let pac_k0 = pac_k0_node_magnitude(&pac_summary, "n1").unwrap();
        let pxf_k0 = pxf_first_k0_node_magnitude(&pxf_summary, "n1").unwrap();
        let rel = (pxf_k0 - pac_k0).abs() / pac_k0;
        println!("pxf-autonomous k0 n1: pac={pac_k0:e} pxf={pxf_k0:e} rel={rel:e}");
        assert!(pxf_k0.is_finite() && pxf_k0 > 0.0);
        assert!(
            rel <= 1e-12,
            "PXF-autonomous vs PAC-autonomous k0 rel {rel:e}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pnoise_autonomous_finite_and_slope_spot() {
        // Simulate-level slope spot (coarse band, mirroring the
        // core gate-6 derivation at the arm's default flicker,
        // where the KF=1e-25 POST term is negligible against the
        // white term and the slope is the white rho^-2 pole
        // slope): densities at rho=0.03 and rho=0.1 from the m=1
        // harmonic of the SOLVED f0, ascending-frequency sweep,
        // log-slope in the coarse band [-2.8, -1.2].
        let root = package_unique_temp();
        let circuit = pac_autonomous_ring_circuit();
        let steps = PAC_AUTONOMOUS_STEPS;
        let standalone = pac_autonomous_standalone_period(&circuit, steps);
        let f0 = 1.0 / standalone;
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pnoise {
                period: PAC_AUTONOMOUS_PERIOD_GUESS,
                harmonics: 5,
                output_node: "n1".to_string(),
                start_frequency: f0 * 1.03,
                stop_frequency: f0 * 1.1,
                points: 2,
                trajectory_steps: steps,
                input_source: None,
                conversion_sideband: 0,
                autonomous: true,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("pnoise-autonomous summary: {}", summary.to_json());
        let counters = summary.pnoise().expect("pnoise counters");
        assert_eq!(
            counters.trajectory,
            PacTrajectory::PssAutonomous {
                steps_per_period: steps
            }
        );
        assert_eq!(counters.period, standalone);
        assert!(
            summary
                .to_json()
                .contains("\"trajectory\":\"pss-autonomous\"")
        );
        let sweep = summary.sweep().expect("pnoise sweep");
        let signal = sweep
            .signals
            .iter()
            .find(|signal| signal.name == "outputDensity")
            .expect("outputDensity");
        assert_eq!(signal.preview.len(), 2);
        // Ascending axis: preview[0] is rho=0.03, preview[1] rho=0.1.
        let (s_rho03, s_rho10) = (signal.preview[0].1, signal.preview[1].1);
        assert!(
            s_rho03.is_finite() && s_rho03 > 0.0,
            "S(rho=.03)={s_rho03:e}"
        );
        assert!(
            s_rho10.is_finite() && s_rho10 > 0.0,
            "S(rho=.1)={s_rho10:e}"
        );
        let slope = (s_rho03 / s_rho10).ln() / (0.03f64 / 0.1f64).ln();
        println!(
            "pnoise-autonomous slope spot: S(rho=0.03)={s_rho03:e} S(rho=0.1)={s_rho10:e} \
             slope={slope:e} (coarse band [-2.8, -1.2], white limit -2)"
        );
        assert!(s_rho03 > s_rho10, "density must rise toward the m=1 pole");
        assert!(
            (-2.8..=-1.2).contains(&slope),
            "slope {slope:e} outside coarse band [-2.8, -1.2] \
             (S_rho03={s_rho03:e}, S_rho10={s_rho10:e})"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pnoise_autonomous_referral_runs_and_derived_rho_refusal_surfaces_named() {
        // Autonomous + referral composes: the admitted pair
        // (f_in at rho=0.1 from m=1, f_out = f_in + f0_solved at
        // rho=0.1 from m=2, kappa=1) runs with finite referred
        // density, and the derived-axis rho refusal (f_in at
        // rho=0.01) surfaces by name as a Runtime error from the
        // core conversion guard at the solved f0.
        let root = package_unique_temp();
        let circuit = pac_autonomous_ring_circuit();
        let steps = PAC_AUTONOMOUS_STEPS;
        let standalone = pac_autonomous_standalone_period(&circuit, steps);
        let f0 = 1.0 / standalone;
        let make = |f_out: f64| Analysis::Pnoise {
            period: PAC_AUTONOMOUS_PERIOD_GUESS,
            harmonics: 5,
            output_node: "n1".to_string(),
            start_frequency: f_out,
            stop_frequency: f_out,
            points: 1,
            trajectory_steps: steps,
            input_source: Some("IPROBE".to_string()),
            conversion_sideband: 1,
            autonomous: true,
        };
        let admitted = run_bound_for_test(
            &root,
            &circuit,
            &make(f0 * 2.1),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!("pnoise-autonomous referral summary: {}", admitted.to_json());
        let counters = admitted.pnoise().expect("pnoise counters");
        assert_eq!(
            counters.trajectory,
            PacTrajectory::PssAutonomous {
                steps_per_period: steps
            }
        );
        assert_eq!(counters.period, standalone);
        assert_eq!(counters.input_source, Some("IPROBE".to_string()));
        assert_eq!(counters.conversion_sideband, 1);
        assert!(counters.integrated_input_variance.is_some());
        let referred = pnoise_referred_density(&admitted, "n1").unwrap();
        let sweep = admitted.sweep().expect("referral sweep");
        assert_eq!(
            sweep.signals.len(),
            2,
            "{:?}",
            sweep.signals.iter().map(|s| &s.name).collect::<Vec<_>>()
        );
        println!(
            "pnoise-autonomous referral: referred_sqrt={referred:e} \
             output_preview={:?} referred_preview={:?}",
            sweep.signals[0].preview, sweep.signals[1].preview
        );
        assert!(referred.is_finite() && referred > 0.0);
        assert!(sweep.signals[0].preview[0].1.is_finite() && sweep.signals[0].preview[0].1 > 0.0);
        assert!(sweep.signals[1].preview[0].1.is_finite() && sweep.signals[1].preview[0].1 > 0.0);

        // Derived-axis guard refusal: f_in = f0*1.01 (rho=0.01
        // from m=1), f_out = f_in + f0_solved.
        let refused_f_out = f0 * 1.01 + f0;
        let error = run_bound_for_test(
            &root,
            &circuit,
            &make(refused_f_out),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        println!("pnoise-autonomous derived rho refusal (expected): {error}");
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error.message().contains("PNoise conversion autonomous"),
            "{error}"
        );
        assert!(error.message().contains("RHO_MIN"), "{error}");
        assert!(error.message().contains("f0_solved"), "{error}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_autonomous_rho_and_steps_floor_refusals_surface_named() {
        // Rho guard: a PAC input exactly at the solved f0
        // (rho=0 from m=1) is refused by name as Runtime after
        // the trajectory acquisition. Steps floor:
        // autonomous with steps=0 is NOT pre-checked in resolve
        // and is refused by the core floor by name at run time
        // (PAC and PXF share the trajectory validation label).
        let root = package_unique_temp();
        let circuit = pac_autonomous_ring_circuit();
        let steps = PAC_AUTONOMOUS_STEPS;
        let standalone = pac_autonomous_standalone_period(&circuit, steps);
        let f0 = 1.0 / standalone;
        let error = run_bound_for_test(
            &root,
            &circuit,
            &Analysis::Pac {
                period: PAC_AUTONOMOUS_PERIOD_GUESS,
                harmonics: 5,
                input_source: "IPROBE".to_string(),
                start_frequency: f0,
                stop_frequency: f0,
                points: 1,
                trajectory_steps: steps,
                autonomous: true,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        println!("pac-autonomous rho refusal (expected): {error}");
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(error.message().contains("PAC autonomous"), "{error}");
        assert!(error.message().contains("RHO_MIN"), "{error}");
        assert!(error.message().contains("f0_solved"), "{error}");

        for analysis in [
            Analysis::Pac {
                period: PAC_AUTONOMOUS_PERIOD_GUESS,
                harmonics: 1,
                input_source: "IPROBE".to_string(),
                start_frequency: 300.0,
                stop_frequency: 300.0,
                points: 1,
                trajectory_steps: 0,
                autonomous: true,
            },
            Analysis::Pxf {
                period: PAC_AUTONOMOUS_PERIOD_GUESS,
                harmonics: 1,
                input_sources: vec!["IPROBE".to_string()],
                start_frequency: 300.0,
                stop_frequency: 300.0,
                points: 1,
                trajectory_steps: 0,
                autonomous: true,
            },
        ] {
            // resolve passes it through untouched (core owns it).
            assert_eq!(
                analysis.resolve(&circuit).unwrap(),
                analysis,
                "{analysis:?}"
            );
            let error =
                run_bound_for_test(&root, &circuit, &analysis, AccuracyMode::Moderate, false)
                    .unwrap_err();
            println!("autonomous steps=0 floor refusal (expected): {error}");
            assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
            assert!(
                error.message().contains(
                    "PAC autonomous PSS trajectory steps_per_period 0 is below the minimum 5"
                ),
                "{error}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pac_autonomous_trajectory_work_cap_refusal_surfaces_named() {
        // n=42 ladder (41 non-ground nodes + the VLO branch, as
        // in `pnoise_run_bound_referral_named_refusals_surface`)
        // at steps=20_000 autonomous: work = (42 + 2) * 20_000 =
        // 880_000 > 200_000, refused by name BEFORE any shooting.
        let root = package_unique_temp();
        let mut ladder = Circuit::new();
        let mut previous = ladder.node("n0");
        let ground = ladder.ground();
        ladder.voltage_waveform(
            "VLO",
            previous,
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 2.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        for index in 1..=40 {
            let node = ladder.node(&format!("n{index}"));
            ladder.resistor(&format!("R{index}"), previous, node, 1_000.0);
            previous = node;
        }
        let n = ladder.unknowns();
        println!("pac-autonomous work-cap ladder unknowns n={n}");
        assert_eq!(n, 42, "ladder fixture must be the n=42 cap fixture");
        let error = run_bound_for_test(
            &root,
            &ladder,
            &Analysis::Pac {
                period: 1e-3,
                harmonics: 1,
                input_source: "VLO".to_string(),
                start_frequency: 300.0,
                stop_frequency: 300.0,
                points: 1,
                trajectory_steps: 20_000,
                autonomous: true,
            },
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        println!("pac-autonomous work-cap refusal (expected): {error}");
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error
                .message()
                .contains("PAC autonomous PSS trajectory work estimate 880000")
                && error.message().contains("(42 + 2) * 20000")
                && error.message().contains("exceeds the cap 200000"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    // --- Analysis::Pnoise (periodic noise) ---

    /// LTI resistive divider on a large 1 kHz sine LO (`VLO`, 2 V,
    /// period 1 ms): `R1` (lo->out) and `R2` (out->gnd), 1 k each,
    /// no reactive element. `out` is registered first so the empty
    /// output-node default (first non-ground node) is `out`. The
    /// analytic output PSD is `4 k T (R1||R2)` at every frequency.
    fn pnoise_resistive_circuit() -> (Circuit, f64) {
        let period = 1.0e-3;
        let mut circuit = Circuit::new();
        let output = circuit.node("out");
        let lo = circuit.node("lo");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VLO",
            lo,
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 2.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", lo, output, 1_000.0);
        circuit.resistor("R2", output, ground, 1_000.0);
        (circuit, period)
    }

    fn pnoise_test_analysis(period: f64, output_node: &str) -> Analysis {
        Analysis::Pnoise {
            period,
            harmonics: 2,
            output_node: output_node.to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 0,
            input_source: None,
            conversion_sideband: 0,
            autonomous: false,
        }
    }

    /// Saturation common-source stage on a sine LO (the
    /// `tests/pnoise.rs` G3 fixture shape): 3.3 V rail, 1 k drain
    /// resistor, bare Level-1 card, gate LO amplitude 0.3 about
    /// 1.0 V at 1 MHz, so `gm(t)` genuinely varies along the
    /// trajectory with no triode/cutoff kink.
    fn pnoise_mosfet_circuit() -> (Circuit, f64) {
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
            crate::Waveform::Sine {
                offset: 1.0,
                amplitude: 0.3,
                frequency: 1.0e6,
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
        (circuit, 1.0e-6)
    }

    /// F2 isolated-LO fixture (the `tests/pnoise.rs` F2 Level-1
    /// shape): the same saturation stage DC-biased at gate
    /// 1.0 V, plus a 0.5 V, 1 MHz sine LO on a branch sharing
    /// only ground with the MOSFET branch, so `Id`/`gm` and
    /// every noise intensity are constant along the trajectory
    /// while the circuit is genuinely periodic. The POST
    /// flicker kernel then collapses to its `r = 0` term and
    /// the output density is the OP flicker formula through
    /// the (constant) transfer — the closed form derived in
    /// `pnoise_run_bound_flicker_dominates_at_low_frequency`.
    fn pnoise_mosfet_isolated_lo_circuit() -> (Circuit, f64) {
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let gate = circuit.node("gate");
        let output = circuit.node("out");
        let lo = circuit.node("lo");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, 3.3);
        circuit.voltage_source("VG", gate, ground, 1.0);
        circuit.voltage_waveform(
            "VLO",
            lo,
            ground,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 0.5,
                frequency: 1.0e6,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("RLO", lo, ground, 1_000.0);
        circuit.resistor("RD", vdd, output, 1_000.0);
        let model = MosfetModel {
            lambda: 0.02,
            gamma: 0.0,
            kt1: 0.0,
            ute: 0.0,
            ..MosfetModel::nmos(0.4, 2.0e-6)
        };
        circuit.mosfet("M1", output, gate, ground, ground, 1.0e-3, 1.0e-6, model);
        (circuit, 1.0e-6)
    }

    fn endpoint_pnoise_block() -> PnoiseSummary {
        PnoiseSummary {
            period: 1e-3,
            harmonics: 2,
            samples_per_period: 15,
            output_node: "out".to_string(),
            points: 3,
            residual_ratio: 0.5,
            tail_ratio: 0.25,
            trajectory: PacTrajectory::Hb,
            trajectory_phase_time: 0.0,
            pss_period_evaluations: 0,
            hb_newton_iterations: 3,
            hb_residual_ratio: 0.125,
            hb_tail_ratio: 0.0625,
            included_source_count: 2,
            excluded_source_count: 1,
            included_source_classes: vec!["resistor thermal".to_string()],
            excluded_source_classes: vec!["capacitor".to_string()],
            cross_term_max_fraction: 0.375,
            integrated_output_variance: 0.25,
            input_source: None,
            conversion_sideband: 0,
            integrated_input_variance: None,
        }
    }

    #[test]
    fn pnoise_identity_folds_all_fields_and_trajectory_only_when_positive() {
        let variant = |period: f64,
                       harmonics: usize,
                       output_node: &str,
                       start_frequency: f64,
                       stop_frequency: f64,
                       points: usize,
                       trajectory_steps: usize| {
            Analysis::Pnoise {
                period,
                harmonics,
                output_node: output_node.to_string(),
                start_frequency,
                stop_frequency,
                points,
                trajectory_steps,
                input_source: None,
                conversion_sideband: 0,
                autonomous: false,
            }
        };
        let analysis = variant(1e-3, 1, "out", 300.0, 1700.0, 2, 0);
        assert_eq!(analysis.name(), "pnoise");
        // The exact fold at `trajectory_steps == 0`: every stored
        // field, no trajectory token, plus the flicker token at
        // the arm's default parameters (always present for arm
        // runs now that the `KF = 0` pin is removed; the
        // pre-unpin legacy strings had neither token — see
        // `pnoise_flicker_identity_folds_only_when_kf_positive`).
        assert_eq!(
            analysis.identity_text(),
            "analysis: pnoise period=0.001 harmonics=1 output=out \
             start=300 stop=1700 points=2 \
             flicker kf=0.0000000000000000000000001 af=1 \
             gamma=0.6666666666666666 cox=0.017265666234960002\n"
        );
        // `> 0` folds the trajectory selection after
        // `points=<n>` (the PAC fold), with the flicker token
        // after the trajectory position.
        assert_eq!(
            variant(1e-3, 1, "out", 300.0, 1700.0, 2, 2000).identity_text(),
            "analysis: pnoise period=0.001 harmonics=1 output=out \
             start=300 stop=1700 points=2 trajectory=pss steps=2000 \
             flicker kf=0.0000000000000000000000001 af=1 \
             gamma=0.6666666666666666 cox=0.017265666234960002\n"
        );
        let others = [
            variant(2e-3, 1, "out", 300.0, 1700.0, 2, 0),
            variant(1e-3, 2, "out", 300.0, 1700.0, 2, 0),
            variant(1e-3, 1, "in", 300.0, 1700.0, 2, 0),
            variant(1e-3, 1, "", 300.0, 1700.0, 2, 0),
            variant(1e-3, 1, "out", 301.0, 1700.0, 2, 0),
            variant(1e-3, 1, "out", 300.0, 1701.0, 2, 0),
            variant(1e-3, 1, "out", 300.0, 1700.0, 3, 0),
            variant(1e-3, 1, "out", 300.0, 1700.0, 2, 2000),
        ];
        let base = "model-package: open_demo_level1\n";
        let run = |text: &str| run_identity("pnoiserc", "pnoise", &format!("{base}{text}"));
        for other in &others {
            assert_ne!(analysis.identity_text(), other.identity_text(), "{other:?}");
            assert_ne!(
                run(&analysis.identity_text()),
                run(&other.identity_text()),
                "{other:?}"
            );
        }
        assert_eq!(analysis.identity_text(), analysis.identity_text());
        // PNoise does not collide with PAC/PXF/noise at like fields.
        assert_ne!(
            analysis.identity_text(),
            pac_test_analysis_for(1e-3, "VPROBE").identity_text()
        );
        assert_ne!(
            analysis.identity_text(),
            Analysis::Noise {
                start_frequency: 300.0,
                stop_frequency: 1700.0,
                points: 2,
                output_node: Some("out".to_string()),
                input_source: None,
            }
            .identity_text()
        );

        // The builder mirrors `pac()`: same defaults, PNoise
        // analysis only, trailing `trajectory_steps`, generic
        // setters chain onto it, an empty output node is carried
        // as the empty string (the documented default).
        let request = SimulationRequest::pnoise(
            "pnoiserc", 1e-3, 1, "out", 300.0, 1700.0, 2, 0, None, 0, false,
        );
        assert_eq!(request.schematic_name, "pnoiserc");
        assert_eq!(request.analysis, analysis);
        assert_eq!(request.device_package, DEFAULT_DEVICE_PACKAGE);
        assert_eq!(request.model_package, DEFAULT_MODEL_PACKAGE);
        assert!(!request.persist);
        assert_eq!(request.solver, SolverKind::SparseLu);
        assert!(!request.adaptive);
        assert_eq!(request.temperature_k, None);
        assert!(request.with_persist(true).persist);
        let defaulted =
            SimulationRequest::pnoise("pnoiserc", 1e-3, 1, "", 300.0, 1700.0, 2, 0, None, 0, false);
        assert_eq!(
            defaulted.analysis,
            variant(1e-3, 1, "", 300.0, 1700.0, 2, 0)
        );
    }

    #[test]
    fn pnoise_flicker_identity_folds_only_when_kf_positive() {
        // Presence-keyed like temperature: the token folds the
        // flicker parameters (and gamma) ONLY at `KF > 0`; at
        // `KF = 0` it is empty, reproducing the legacy
        // `KF = 0`-pinned-era PNoise identity text exactly.
        let default = NoiseParameters::default();
        let token = pnoise_flicker_identity(&default);
        assert_eq!(
            token,
            " flicker kf=0.0000000000000000000000001 af=1 \
             gamma=0.6666666666666666 cox=0.017265666234960002"
        );
        // The arm always passes the defaults, so the analysis
        // identity carries this token after points/trajectory.
        let analysis = Analysis::Pnoise {
            period: 1e-3,
            harmonics: 1,
            output_node: "out".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 0,
            input_source: None,
            conversion_sideband: 0,
            autonomous: false,
        };
        assert!(
            analysis.identity_text().ends_with(&format!("{token}\n")),
            "{}",
            analysis.identity_text()
        );

        // `KF = 0` explicit construction: no token, and the
        // identity text rebuilt with the (empty) token is the
        // exact pre-unpin legacy string.
        let kf0 = NoiseParameters {
            flicker_kf: 0.0,
            ..default
        };
        assert_eq!(pnoise_flicker_identity(&kf0), "");
        assert_eq!(
            format!(
                "analysis: pnoise period=0.001 harmonics=1 output=out \
                 start=300 stop=1700 points=2{}\n",
                pnoise_flicker_identity(&kf0)
            ),
            "analysis: pnoise period=0.001 harmonics=1 output=out \
             start=300 stop=1700 points=2\n"
        );

        // Gamma folds iff `KF > 0`: a gamma-only difference
        // changes the token at the default `KF`, and is inert
        // (empty token) at `KF = 0`.
        let gamma_other = NoiseParameters {
            gamma: 1.0,
            ..default
        };
        assert_ne!(pnoise_flicker_identity(&gamma_other), token);
        assert!(
            pnoise_flicker_identity(&gamma_other).contains("gamma=1 "),
            "{}",
            pnoise_flicker_identity(&gamma_other)
        );
        let kf0_gamma_other = NoiseParameters { gamma: 1.0, ..kf0 };
        assert_eq!(pnoise_flicker_identity(&kf0_gamma_other), "");

        // AF/Cox fold under the same condition (inert at
        // `KF = 0`), and a `KF` difference itself folds.
        for changed in [
            NoiseParameters {
                flicker_af: 2.0,
                ..default
            },
            NoiseParameters {
                oxide_capacitance: 0.008,
                ..default
            },
            NoiseParameters {
                flicker_kf: 2.0e-25,
                ..default
            },
        ] {
            assert_ne!(pnoise_flicker_identity(&changed), token, "{changed:?}");
        }
        assert!(
            pnoise_flicker_identity(&NoiseParameters {
                flicker_af: 2.0,
                ..default
            })
            .contains("af=2 "),
            "{}",
            pnoise_flicker_identity(&NoiseParameters {
                flicker_af: 2.0,
                ..default
            })
        );
        assert_eq!(
            pnoise_flicker_identity(&NoiseParameters {
                flicker_af: 2.0,
                ..kf0
            }),
            ""
        );
        assert_eq!(
            pnoise_flicker_identity(&NoiseParameters {
                oxide_capacitance: 0.008,
                ..kf0
            }),
            ""
        );

        // `temperature_k` is NOT folded by the flicker token
        // (validated-but-ignored in the core; the circuit
        // temperature folds instead, below).
        let temp_other = NoiseParameters {
            temperature_k: 350.0,
            ..default
        };
        assert_eq!(pnoise_flicker_identity(&temp_other), token);

        // The circuit (request) temperature DOES fold PNoise
        // runs, through the shared `temperature:` line in
        // `run_input_text`, composing with the flicker token.
        let canonical = ".subckt pnoiserc\n.ends pnoiserc\n";
        let absent = run_input_text(
            canonical,
            "open_demo_level1",
            AccuracyMode::Moderate,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &analysis,
        );
        assert!(!absent.contains("temperature:"), "{absent:?}");
        assert!(absent.contains(&token), "{absent:?}");
        let corner = run_input_text(
            canonical,
            "open_demo_level1",
            AccuracyMode::Moderate,
            SolverKind::Dense,
            false,
            Some(350.0),
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &analysis,
        );
        assert_ne!(corner, absent);
        assert!(corner.contains("temperature: 350\n"), "{corner:?}");
        assert!(corner.contains(&token), "{corner:?}");
    }

    #[test]
    fn pnoise_json_block_is_absent_from_legacy_summaries_and_present_for_pnoise() {
        // `endpoint_test_summary` carries `pnoise: None`, exactly
        // as every non-PNoise run_bound arm does, so legacy shapes
        // emit no pnoise block (byte-identical legacy JSON).
        let op = endpoint_test_summary("op", None, None);
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let tran = endpoint_test_summary("tran", None, Some(sweep()));
        let pss = endpoint_test_summary("pss", Some(endpoint_pss_block()), Some(sweep()));
        let mut hb = endpoint_test_summary("hb", None, Some(sweep()));
        hb.hb = Some(endpoint_hb_block());
        let mut pac = endpoint_test_summary("pac", None, Some(sweep()));
        pac.pac = Some(endpoint_pac_block());
        let mut pxf = endpoint_test_summary("pxf", None, Some(sweep()));
        pxf.pxf = Some(endpoint_pxf_block());
        for summary in [&op, &tran, &pss, &hb, &pac, &pxf] {
            assert!(
                !summary.to_json().contains("\"pnoise\":{"),
                "legacy {} JSON gained a pnoise block: {}",
                summary.analysis(),
                summary.to_json()
            );
            assert!(summary.pnoise().is_none());
        }
        // The op shape is pinned byte-for-byte at its legacy form
        // (unmodified by the pnoise block), as in the PAC pin.
        assert_eq!(
            op.to_json(),
            "{\"analysis\":\"op\",\"runId\":\"endpoint-test\",\"accuracy\":\
             {\"mode\":\"moderate\",\"reltol\":1.00000e-6,\"abstol\":1.00000e-9,\
             \"vntol\":1.00000e-9,\"maxIterations\":200},\"iterations\":0,\
             \"converged\":true,\"solver\":\"dense\",\"nodeVoltages\":[]}"
        );

        // A PNoise summary emits exactly one pnoise block, with the
        // PAC-style key naming; the trajectory keys are omitted on
        // the HB path.
        let mut pnoise = endpoint_test_summary("pnoise", None, Some(sweep()));
        pnoise.pnoise = Some(endpoint_pnoise_block());
        let json = pnoise.to_json();
        assert!(
            json.contains(
                "\"pnoise\":{\"period\":0.001,\"harmonics\":2,\"samplesPerPeriod\":15,\
                 \"outputNode\":\"out\",\"points\":3,\"residualRatio\":0.5,\"tailRatio\":0.25,\
                 \"hbNewtonIterations\":3,\"hbResidualRatio\":0.125,\"hbTailRatio\":0.0625,\
                 \"includedSourceCount\":2,\"excludedSourceCount\":1,\
                 \"includedSourceClasses\":[\"resistor thermal\"],\
                 \"excludedSourceClasses\":[\"capacitor\"],\
                 \"crossTermMaxFraction\":0.375,\"integratedOutputVariance\":0.25}"
            ),
            "{json}"
        );
        assert!(!json.contains("\"trajectory\":"), "{json}");
        assert!(pnoise.pnoise().is_some());

        // On the PSS path the block gains exactly the PAC/PXF
        // trajectory keys, immediately after `hbTailRatio`.
        let mut pss_block = endpoint_pnoise_block();
        pss_block.trajectory = PacTrajectory::Pss {
            steps_per_period: 2000,
        };
        pss_block.trajectory_phase_time = 0.0005;
        pss_block.pss_period_evaluations = 7;
        pnoise.pnoise = Some(pss_block);
        let json = pnoise.to_json();
        assert!(
            json.contains(
                "\"hbTailRatio\":0.0625,\"trajectory\":\"pss\",\"trajectorySteps\":2000,\
                 \"trajectoryPhaseTime\":0.0005,\"pssPeriodEvaluations\":7,\
                 \"includedSourceCount\":2"
            ),
            "{json}"
        );
    }

    #[test]
    fn pnoise_resolve_defaults_empty_output_to_the_first_non_ground_node() {
        // Landed Noise contract (read from `Analysis::resolve`):
        // `output_node: None` selects `circuit.node_names().get(1)`
        // — the first non-ground node — else the runtime error
        // `noise analysis needs a non-ground node`; a `Some(name)`
        // not among the circuit nodes is the runtime error
        // `unknown output node '<name>'` (no available-node list).
        // PNoise carries `output_node: String`, so the empty/blank
        // string is the `None` analogue, with the same errors
        // (analysis name adapted): `pnoise analysis needs a
        // non-ground node`, and `unknown output node '<name>'`.
        let (circuit, period) = pnoise_resistive_circuit();
        // `out` was registered first, so it is the first
        // non-ground node.
        let resolved = pnoise_test_analysis(period, "").resolve(&circuit).unwrap();
        assert_eq!(resolved, pnoise_test_analysis(period, "out"));
        assert_eq!(
            resolved.identity_text(),
            pnoise_test_analysis(period, "out").identity_text(),
            "the defaulted and explicit runs are the same analysis"
        );
        // A blank (whitespace-only) name is the same default, as
        // PAC's blank input source is.
        assert_eq!(
            pnoise_test_analysis(period, "  ")
                .resolve(&circuit)
                .unwrap(),
            pnoise_test_analysis(period, "out")
        );
        // An explicit valid node is kept unchanged (ground too: it
        // is a circuit node, and the core defines its density 0).
        for node in ["out", "lo", "0"] {
            assert_eq!(
                pnoise_test_analysis(period, node)
                    .resolve(&circuit)
                    .unwrap(),
                pnoise_test_analysis(period, node),
                "{node}"
            );
        }
        // Unknown names are named runtime errors in the noise
        // voice, never silently replaced.
        let error = pnoise_test_analysis(period, "NOPE")
            .resolve(&circuit)
            .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert_eq!(error.message(), "unknown output node 'NOPE'");

        // No non-ground node at all: the empty default has nothing
        // to select.
        let ground_only = Circuit::new();
        let error = pnoise_test_analysis(period, "")
            .resolve(&ground_only)
            .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert_eq!(error.message(), "pnoise analysis needs a non-ground node");
    }

    #[test]
    fn pnoise_run_bound_resistive_matches_analytic_and_op_noise_and_persists() {
        // Bands (mirroring the spike `tests/pnoise.rs` G1b
        // derivation): the PNoise block stamps carry the
        // `GMIN = 1e-12` S shunt on every node while the analytic
        // form and the OP `Circuit::noise` matrix do not; against
        // the fixture's ~1e-3 S branch admittances that perturbs a
        // transfer by ~1e-9 relative and a density by ~2e-9, and
        // dense-LU roundoff at this size is orders below. Asserted
        // relative band 5e-9 on the PSD (`output_density` is a PSD
        // in V^2/Hz; its square root is the density in V/sqrt(Hz),
        // so a relative PSD band of 5e-9 is ~2.5e-9 on the root).
        const BAND: f64 = 5.0e-9;
        let root = package_unique_temp();
        ProjectStore::create(
            &root,
            "pnoise-demo",
            icstudio_project::ObjectId::new(0x3333_4444_5555_6666, 0x7777_8888_9999_aaaa),
        )
        .unwrap();
        let (circuit, period) = pnoise_resistive_circuit();
        let analysis = pnoise_test_analysis(period, "out");
        let summary = run_bound(
            &root,
            &circuit,
            "pnoise-canonical",
            "pnoiserc",
            "open_demo_level1",
            &analysis,
            AccuracyMode::Conservative,
            true,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        println!("pnoise summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "pnoise");
        assert!(summary.pac().is_none());
        assert!(summary.pxf().is_none());
        assert!(summary.hb().is_none());
        assert!(summary.pss().is_none());
        assert!(summary.noise().is_none());
        let counters = summary.pnoise().expect("pnoise counters");
        assert!((counters.period - period).abs() <= 1e-12 * period);
        assert_eq!(counters.harmonics, 2);
        assert_eq!(counters.samples_per_period, 3 * (2 * 2 + 1));
        assert_eq!(counters.output_node, "out");
        assert_eq!(counters.points, 2);
        assert!(counters.residual_ratio <= 1.0, "{counters:?}");
        assert!(counters.hb_residual_ratio <= 1.0, "{counters:?}");
        assert!(counters.hb_newton_iterations >= 1, "{counters:?}");
        assert_eq!(
            summary.iterations(),
            counters.hb_newton_iterations,
            "summary iterations must be the HB Newton count"
        );
        assert_eq!(counters.included_source_count, 2);
        assert_eq!(counters.excluded_source_count, 0);
        assert_eq!(counters.included_source_classes, vec!["resistor thermal"]);
        assert!(counters.excluded_source_classes.is_empty());
        assert!(counters.cross_term_max_fraction.is_finite(), "{counters:?}");
        // Constant intensities: full == diagonal to rounding, so
        // the cross fraction is ~0.
        assert!(
            counters.cross_term_max_fraction.abs() <= 1e-9,
            "LTI cross fraction {}",
            counters.cross_term_max_fraction
        );
        assert!(counters.integrated_output_variance > 0.0, "{counters:?}");

        let json = summary.to_json();
        assert!(json.contains("\"analysis\":\"pnoise\""), "{json}");
        assert!(json.contains("\"pnoise\":{\"period\":"), "{json}");
        assert!(json.contains("\"outputNode\":\"out\""), "{json}");
        assert!(json.contains("\"includedSourceCount\":2"), "{json}");
        assert!(json.contains("\"crossTermMaxFraction\":"), "{json}");
        assert!(!json.contains("\"trajectory\":"), "{json}");
        assert!(!json.contains("\"pac\":{"), "{json}");
        assert!(!json.contains("\"hb\":{"), "{json}");

        // The sweep is the single full-mode density signal.
        let sweep = summary.sweep().expect("pnoise sweep");
        assert_eq!(sweep.points, 2);
        assert_eq!(sweep.start, 300.0);
        assert_eq!(sweep.stop, 1700.0);
        assert_eq!(sweep.signals.len(), 1);
        let signal = &sweep.signals[0];
        assert_eq!(signal.name, "outputDensity");
        assert_eq!(signal.unit, "V^2/Hz");
        assert_eq!(signal.samples, 2);
        assert_eq!(signal.preview[0].0, 300.0);
        assert_eq!(signal.preview[1].0, 1700.0);

        // Analytic PSD: `4 k T (R1||R2)` with `R1 = R2 = 1 k` at
        // the nominal (circuit-effective) temperature.
        let r_th = 1_000.0 * 1_000.0 / 2_000.0;
        let analytic_psd = 4.0
            * icstudio_models::BOLTZMANN_CONSTANT
            * icstudio_models::NOMINAL_TEMPERATURE_K
            * r_th;
        // LTI zero-LO equivalence spot (G1b): OP noise on the same
        // circuit at the same frequencies, referred to `VLO`.
        let op = circuit.noise("out", "VLO", 300.0, 1700.0, 2).unwrap();
        assert_eq!(op.frequencies, vec![300.0, 1700.0]);
        let mut worst_analytic = 0.0f64;
        let mut worst_op = 0.0f64;
        for (index, &(_, value)) in signal.preview.iter().enumerate() {
            let rel_analytic = (value - analytic_psd).abs() / analytic_psd;
            let rel_op = (value - op.output_density[index]).abs() / op.output_density[index];
            worst_analytic = worst_analytic.max(rel_analytic);
            worst_op = worst_op.max(rel_op);
            println!(
                "pnoise resistive f={}: psd={:e} analytic={:e} op={:e} \
                 rel_analytic={:e} rel_op={:e}",
                signal.preview[index].0,
                value,
                analytic_psd,
                op.output_density[index],
                rel_analytic,
                rel_op
            );
            assert!(value > 0.0 && value.is_finite());
        }
        println!(
            "pnoise resistive: worst rel vs analytic = {worst_analytic:e}, \
             vs OP = {worst_op:e} (band {BAND:e})"
        );
        assert!(
            worst_analytic <= BAND,
            "PSDs vs analytic 4kT*Rth: worst rel {worst_analytic:e} over band {BAND:e}"
        );
        assert!(
            worst_op <= BAND,
            "PSDs vs OP noise (G1b LTI limit): worst rel {worst_op:e} over band {BAND:e}"
        );

        // Integrated variance is the log-trapezoidal integral of
        // the carried densities (two points here).
        let (f0, v0) = signal.preview[0];
        let (f1, v1) = signal.preview[1];
        let expected_integrated = 0.5 * (v0 * f0 + v1 * f1) * (f1 / f0).ln();
        assert!(
            (counters.integrated_output_variance - expected_integrated).abs()
                <= 1e-12 * expected_integrated,
            "integrated {} vs preview integral {expected_integrated:e}",
            counters.integrated_output_variance
        );

        // Persisted: the single `outputDensity` signal (V^2/Hz)
        // over the output-frequency axis, values equal to the
        // summary preview.
        assert_eq!(summary.persisted_run(), Some(summary.run_id()));
        let stored = ResultStore::open(&results_root(&root).join(summary.run_id())).unwrap();
        assert_eq!(stored.manifest().analysis, "pnoise");
        assert_eq!(stored.manifest().run_id, summary.run_id());
        assert_eq!(stored.signals().len(), 1);
        let persisted = stored
            .signals()
            .get("outputDensity")
            .expect("persisted outputDensity");
        assert_eq!(persisted.unit, "V^2/Hz");
        assert_eq!(persisted.axis, vec![300.0, 1700.0]);
        assert_eq!(
            persisted.values,
            signal.preview.iter().map(|&(_, v)| v).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pnoise_run_bound_mosfet_matches_the_core_solution() {
        // The run_bound arm must reproduce a direct core run with
        // the same options (library-default noise parameters,
        // flicker included at `KF = 1e-25` -- the unpinned
        // default in the PNoise arm above, HB trajectory)
        // bit for bit in the carried fields: same deterministic
        // HB solve, same adjoint solves, `integrate()` from the
        // solution.
        let root = package_unique_temp();
        let (circuit, period) = pnoise_mosfet_circuit();
        let analysis = Analysis::Pnoise {
            period,
            harmonics: 5,
            output_node: "out".to_string(),
            start_frequency: 1.3e6,
            stop_frequency: 3.7e6,
            points: 3,
            trajectory_steps: 0,
            input_source: None,
            conversion_sideband: 0,
            autonomous: false,
        };
        let summary =
            run_bound_for_test(&root, &circuit, &analysis, AccuracyMode::Moderate, false).unwrap();
        println!("pnoise mosfet summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "pnoise");
        let counters = summary.pnoise().expect("pnoise counters");

        let frequencies = crate::ac_frequencies(1.3e6, 3.7e6, 3).unwrap();
        let solution = circuit
            .periodic_noise_with_trajectory(
                &PnoiseOptions {
                    period,
                    harmonics: 5,
                    output_node: "out".to_string(),
                    output_frequencies: frequencies,
                    noise: NoiseParameters::default(),
                    input_source: None,
                    conversion_sideband: 0,
                },
                PacTrajectory::Hb,
                AccuracyMode::Moderate,
            )
            .unwrap();

        assert_eq!(counters.period, solution.period);
        assert_eq!(counters.harmonics, solution.harmonics);
        assert_eq!(counters.samples_per_period, solution.samples_per_period);
        assert_eq!(counters.output_node, solution.output_node);
        assert_eq!(counters.points, solution.frequencies.len());
        assert_eq!(counters.residual_ratio, solution.residual_ratio);
        assert_eq!(counters.tail_ratio, solution.tail_ratio);
        assert_eq!(counters.hb_newton_iterations, solution.hb_newton_iterations);
        assert_eq!(counters.hb_residual_ratio, solution.hb_residual_ratio);
        assert_eq!(counters.hb_tail_ratio, solution.hb_tail_ratio);
        assert_eq!(counters.trajectory, solution.trajectory);
        assert_eq!(
            counters.included_source_count,
            solution.included_source_count
        );
        assert_eq!(
            counters.excluded_source_count,
            solution.excluded_source_count
        );
        assert_eq!(
            counters.included_source_classes,
            solution.included_source_classes
        );
        assert_eq!(
            counters.excluded_source_classes,
            solution.excluded_source_classes
        );
        assert_eq!(
            counters.cross_term_max_fraction,
            solution.cross_term_fraction_max
        );
        assert!(counters.cross_term_max_fraction.is_finite());
        assert_eq!(
            counters.integrated_output_variance,
            solution.integrate(),
            "summary variance must be PnoiseSolution::integrate()"
        );
        // Referral off on this fixture: the summary referral fields
        // mirror the solution's `None`/`0`/`None` exactly.
        assert_eq!(counters.input_source, solution.input_source);
        assert_eq!(counters.input_source, None);
        assert_eq!(counters.conversion_sideband, solution.conversion_sideband);
        assert_eq!(counters.conversion_sideband, 0);
        assert_eq!(
            counters.integrated_input_variance,
            solution.integrated_input_variance
        );
        assert_eq!(counters.integrated_input_variance, None);
        assert_eq!(summary.iterations(), solution.hb_newton_iterations);

        // Included/excluded metadata on this fixture (G3 shape):
        // drain resistor and MOSFET thermal+flicker included
        // (the default `KF > 0` switches the MOSFET class),
        // nothing excluded.
        assert_eq!(counters.included_source_count, 2);
        assert_eq!(counters.excluded_source_count, 0);
        assert_eq!(
            counters.included_source_classes,
            vec!["resistor thermal", "Level-1 MOSFET thermal+flicker"]
        );
        assert_eq!(solution.included_sources, vec!["RD", "M1"]);

        // The sweep preview carries the full-mode densities over
        // the output axis (three points, all previewed).
        let sweep = summary.sweep().expect("pnoise sweep");
        assert_eq!(sweep.points, 3);
        assert_eq!(sweep.signals.len(), 1);
        let signal = &sweep.signals[0];
        assert_eq!(signal.name, "outputDensity");
        assert_eq!(signal.unit, "V^2/Hz");
        assert_eq!(signal.samples, 3);
        assert_eq!(
            signal.preview.iter().map(|&(_, v)| v).collect::<Vec<_>>(),
            solution.output_density,
            "preview must be the core full-mode output_density"
        );
        assert_eq!(
            signal.preview.iter().map(|&(f, _)| f).collect::<Vec<_>>(),
            solution.frequencies
        );
        assert!(
            signal
                .preview
                .iter()
                .all(|&(_, v)| v >= 0.0 && v.is_finite())
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pnoise_run_bound_flicker_dominates_at_low_frequency_against_analytic() {
        // End-to-end through `run_bound` with the arm's default
        // (flicker-inclusive) parameters, on the F2 isolated-LO
        // fixture at 100 Hz. Analytic closed form derived
        // in-test from the OP flicker formula through the
        // constant transfer (the F2 pattern in
        // `tests/pnoise.rs`): saturation Level-1 stage,
        // `Vgs = 1.0`, `Vto = 0.4`, `beta = KP*W/L =
        // 2e-6 * 1e-3/1e-6`, `lambda = 0.02`, `RD = 1 k` to a
        // 3.3 V AC-ground rail. `Id = I0(1 + lambda*Vds)` with
        // `I0 = beta*ov^2/2` and `Vds = 3.3 - Id*RD` is linear
        // in `Id`, giving the closed form below; `gm =
        // beta*ov(1 + lambda*Vds)`, `gds = I0*lambda`. Each
        // drain/RD noise current reaches `out` through
        // `1/(1/RD + gds)` (gate/source/bulk are AC ground for
        // the drain-source injection; the isolated LO branch
        // transfers nothing to `out`). Densities: flicker
        // `KF|Id|^AF/(f Cox L^2)` at the defaults, MOSFET
        // white `4 k T gamma gm`, RD white `4 k T / RD`, all
        // one-sided A^2/Hz at `T = 300.15` (the circuit-
        // effective temperature; `kt1 = ute = 0`).
        //
        // Band derivation: the HB block stamps carry the
        // `GMIN = 1e-12` S shunt against the ~1e-3 S output
        // conductance, perturbing the transfer by ~1e-9
        // relative and a PSD by ~2e-9; Conservative Newton
        // (reltol 1e-9) bounds the operating-point driven
        // `Id`/`gm` error at the same order. The asserted
        // 5e-9 relative PSD band covers both with margin
        // (the F2/G1b band), and the measured deviation is
        // printed below.
        const BAND: f64 = 5.0e-9;
        const FREQUENCY: f64 = 100.0;
        let root = package_unique_temp();
        ProjectStore::create(
            &root,
            "pnoise-flicker-demo",
            icstudio_project::ObjectId::new(0x4444_5555_6666_7777, 0x8888_9999_aaaa_bbbb),
        )
        .unwrap();
        let (circuit, period) = pnoise_mosfet_isolated_lo_circuit();
        let analysis = Analysis::Pnoise {
            period,
            harmonics: 5,
            output_node: "out".to_string(),
            start_frequency: FREQUENCY,
            stop_frequency: FREQUENCY,
            points: 1,
            trajectory_steps: 0,
            input_source: None,
            conversion_sideband: 0,
            autonomous: false,
        };
        let summary = run_bound(
            &root,
            &circuit,
            "pnoise-flicker-canonical",
            "pnoiserc",
            "open_demo_level1",
            &analysis,
            AccuracyMode::Conservative,
            true,
            SolverKind::Dense,
            false,
            None,
            None,
            &BTreeMap::new(),
            &BTreeMap::new(),
        )
        .unwrap();
        println!("pnoise flicker summary: {}", summary.to_json());
        assert_eq!(summary.analysis(), "pnoise");
        let counters = summary.pnoise().expect("pnoise counters");
        assert!(
            counters
                .included_source_classes
                .contains(&"Level-1 MOSFET thermal+flicker".to_string()),
            "default KF>0 must switch the MOSFET class to thermal+flicker: {:?}",
            counters.included_source_classes
        );
        let sweep = summary.sweep().expect("pnoise sweep");
        assert_eq!(sweep.signals.len(), 1);
        let signal = &sweep.signals[0];
        assert_eq!(signal.name, "outputDensity");
        assert_eq!(signal.unit, "V^2/Hz");
        assert_eq!(signal.preview[0].0, FREQUENCY);
        let psd = signal.preview[0].1;
        assert!(psd > 0.0 && psd.is_finite(), "psd {psd:e}");

        // Closed form (see the derivation above).
        let rd = 1_000.0f64;
        let vdd = 3.3f64;
        let lambda = 0.02f64;
        let overdrive = 1.0f64 - 0.4f64;
        let beta = 2.0e-6 * (1.0e-3 / 1.0e-6);
        let i0 = 0.5 * beta * overdrive * overdrive;
        let id = i0 * (1.0 + lambda * vdd) / (1.0 + i0 * lambda * rd);
        let vds = vdd - id * rd;
        assert!(
            vds > overdrive,
            "fixture must stay in saturation: vds {vds}"
        );
        let gm = beta * overdrive * (1.0 + lambda * vds);
        let gds = i0 * lambda;
        let noise = NoiseParameters::default();
        let four_kt =
            4.0 * icstudio_models::BOLTZMANN_CONSTANT * icstudio_models::NOMINAL_TEMPERATURE_K;
        let flicker_current = noise.flicker_kf * id.abs().powf(noise.flicker_af)
            / (FREQUENCY * noise.oxide_capacitance * 1.0e-6 * 1.0e-6);
        let thermal_current = four_kt * noise.gamma * gm + four_kt / rd;
        let transfer_squared = 1.0 / (1.0 / rd + gds).powi(2);
        let analytic = (flicker_current + thermal_current) * transfer_squared;
        let analytic_thermal_only = thermal_current * transfer_squared;
        let rel = (psd - analytic).abs() / analytic;
        println!(
            "pnoise flicker dominance @{FREQUENCY} Hz: psd={psd:e} analytic={analytic:e} \
             rel={rel:e} (band {BAND:e}) Id={id:e} gm={gm:e} gds={gds:e} \
             flicker_current={flicker_current:e} thermal_current={thermal_current:e} \
             analytic_thermal_only={analytic_thermal_only:e}",
        );
        assert!(
            rel <= BAND,
            "run_bound flicker PSD {psd:e} vs analytic {analytic:e}: rel {rel:e}"
        );

        // KF=0-pin comparison: a direct core run with the old
        // pinned parameters must differ hugely (flicker really
        // dominates at 100 Hz, and the arm value really is the
        // flicker-inclusive one), while still matching the
        // thermal-only closed form.
        let kf0_solution = circuit
            .periodic_noise_with_trajectory(
                &PnoiseOptions {
                    period,
                    harmonics: 5,
                    output_node: "out".to_string(),
                    output_frequencies: vec![FREQUENCY],
                    noise: NoiseParameters {
                        flicker_kf: 0.0,
                        ..NoiseParameters::default()
                    },
                    input_source: None,
                    conversion_sideband: 0,
                },
                PacTrajectory::Hb,
                AccuracyMode::Conservative,
            )
            .unwrap();
        let kf0_psd = kf0_solution.output_density[0];
        let dominance = psd / kf0_psd;
        let rel_kf0 = (kf0_psd - analytic_thermal_only).abs() / analytic_thermal_only;
        println!(
            "pnoise flicker dominance ratio: run_bound {psd:e} / KF=0 core {kf0_psd:e} = \
             {dominance:e}; KF=0 vs analytic thermal-only rel={rel_kf0:e} \
             classes={:?}",
            kf0_solution.included_source_classes
        );
        assert!(
            dominance > 100.0,
            "flicker must dominate thermal at 100 Hz, ratio {dominance:e}"
        );
        assert!(
            rel_kf0 <= BAND,
            "KF=0 core {kf0_psd:e} vs analytic thermal-only {analytic_thermal_only:e}: \
             rel {rel_kf0:e}"
        );

        // Persisted signal unchanged in name/unit/shape.
        assert_eq!(summary.persisted_run(), Some(summary.run_id()));
        let stored = ResultStore::open(&results_root(&root).join(summary.run_id())).unwrap();
        assert_eq!(stored.manifest().analysis, "pnoise");
        assert_eq!(stored.manifest().run_id, summary.run_id());
        assert_eq!(stored.signals().len(), 1);
        let persisted = stored
            .signals()
            .get("outputDensity")
            .expect("persisted outputDensity");
        assert_eq!(persisted.unit, "V^2/Hz");
        assert_eq!(persisted.axis, vec![FREQUENCY]);
        assert_eq!(persisted.values, vec![psd]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pnoise_run_bound_defaulting_named_rejections_and_adaptive_guard() {
        let root = package_unique_temp();
        let (circuit, period) = pnoise_resistive_circuit();

        // Direct `run_bound` dispatch (entry points resolve
        // first; the arm resolves idempotently too): an empty
        // output node runs against the first non-ground node,
        // `out` on this fixture.
        let summary = run_bound_for_test(
            &root,
            &circuit,
            &pnoise_test_analysis(period, ""),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        assert_eq!(
            summary.pnoise().expect("pnoise counters").output_node,
            "out"
        );

        // Unknown output node: the same named runtime rejection
        // as resolve, surfaced by the arm before any core work.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &pnoise_test_analysis(period, "NOPE"),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert_eq!(error.message(), "unknown output node 'NOPE'");

        // Points cap (64) from the core validation, surfacing as
        // a runtime error: validation precedes the trajectory, so
        // this is cheap at 65 points.
        let many = Analysis::Pnoise {
            period,
            harmonics: 2,
            output_node: "out".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 65,
            trajectory_steps: 0,
            input_source: None,
            conversion_sideband: 0,
            autonomous: false,
        };
        let error =
            run_bound_for_test(&root, &circuit, &many, AccuracyMode::Moderate, false).unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(error.message().contains("exceeds the cap 64"), "{error}");

        // DC crossing from the core validation: `f = 2000` at
        // `f0 = 1000` puts sideband `k = -2` at DC (H = 5).
        let crossing = Analysis::Pnoise {
            period,
            harmonics: 5,
            output_node: "out".to_string(),
            start_frequency: 2_000.0,
            stop_frequency: 2_000.0,
            points: 1,
            trajectory_steps: 0,
            input_source: None,
            conversion_sideband: 0,
            autonomous: false,
        };
        let error = run_bound_for_test(&root, &circuit, &crossing, AccuracyMode::Moderate, false)
            .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error.message().contains("PNoise input frequency")
                && error.message().contains("crosses DC"),
            "{error}"
        );

        // Adaptive guard: generic (every non-tran analysis), a
        // request error before any solve, direct and via
        // run_bound.
        let analysis = pnoise_test_analysis(period, "out");
        let direct = validate_adaptive(true, &analysis).unwrap_err();
        assert_eq!(direct.kind(), SimulationErrorKind::Request);
        assert!(
            direct
                .message()
                .contains("adaptive is only supported for tran"),
            "{}",
            direct.message()
        );
        let error = run_bound_for_test(&root, &circuit, &analysis, AccuracyMode::Moderate, true)
            .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Request, "{error}");
        assert!(
            error
                .message()
                .contains("adaptive is only supported for tran"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pnoise_referral_identity_is_presence_keyed_after_the_flicker_token() {
        // Presence-keyed on `input_source.is_some()`, appended
        // AFTER the flicker token: ` input=<src> sb=<κ>`.
        // Referral off is the empty token, so the exact legacy
        // identity strings pinned in
        // `pnoise_identity_folds_all_fields_and_trajectory_only_when_positive`
        // (None/0, HB and PSS) are byte-identical — hard
        // constraint, repeated here against the helper.
        assert_eq!(pnoise_referral_identity(None, 0), "");
        assert_eq!(
            pnoise_referral_identity(None, 5),
            "",
            "off folds nothing, whatever kappa carries (core refuses it)"
        );
        assert_eq!(pnoise_referral_identity(Some("VLO"), 0), " input=VLO sb=0");
        assert_eq!(
            pnoise_referral_identity(Some("VIN2"), -1),
            " input=VIN2 sb=-1"
        );
        assert_eq!(pnoise_referral_identity(Some(""), 0), " input= sb=0");

        let referral = |input_source: Option<&str>, kappa: i32, steps: usize| Analysis::Pnoise {
            period: 1e-3,
            harmonics: 1,
            output_node: "out".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: steps,
            input_source: input_source.map(str::to_string),
            conversion_sideband: kappa,
            autonomous: false,
        };
        let flicker = " flicker kf=0.0000000000000000000000001 af=1 \
                       gamma=0.6666666666666666 cox=0.017265666234960002";
        // Off: byte-identical legacy fold (existing goldens).
        assert_eq!(
            referral(None, 0, 0).identity_text(),
            format!(
                "analysis: pnoise period=0.001 harmonics=1 output=out \
                 start=300 stop=1700 points=2{flicker}\n"
            )
        );
        assert_eq!(
            referral(None, 0, 2000).identity_text(),
            format!(
                "analysis: pnoise period=0.001 harmonics=1 output=out \
                 start=300 stop=1700 points=2 trajectory=pss steps=2000{flicker}\n"
            )
        );
        // On at the carrier kappa=0: the token is PRESENT with
        // `sb=0` (presence-keyed, not value-keyed), after flicker.
        assert_eq!(
            referral(Some("VLO"), 0, 0).identity_text(),
            format!(
                "analysis: pnoise period=0.001 harmonics=1 output=out \
                 start=300 stop=1700 points=2{flicker} input=VLO sb=0\n"
            )
        );
        assert_eq!(
            referral(Some("VIN2"), -1, 2000).identity_text(),
            format!(
                "analysis: pnoise period=0.001 harmonics=1 output=out \
                 start=300 stop=1700 points=2 trajectory=pss steps=2000\
                 {flicker} input=VIN2 sb=-1\n"
            )
        );
        // Per-probe and per-kappa folds differ, and on != off.
        let base = referral(None, 0, 0).identity_text();
        for other in [
            referral(Some("VLO"), 0, 0),
            referral(Some("VIN"), 0, 0),
            referral(Some("VLO"), 1, 0),
            referral(Some("VLO"), -1, 0),
        ] {
            assert_ne!(other.identity_text(), base, "{other:?}");
        }
        assert_ne!(
            referral(Some("VLO"), 0, 0).identity_text(),
            referral(Some("VIN"), 0, 0).identity_text()
        );
        assert_ne!(
            referral(Some("VLO"), 1, 0).identity_text(),
            referral(Some("VLO"), -1, 0).identity_text()
        );
        // The builder threads the trailing pair verbatim.
        let built = SimulationRequest::pnoise(
            "pnoiserc",
            1e-3,
            1,
            "out",
            300.0,
            1700.0,
            2,
            0,
            Some("VLO".to_string()),
            0,
            false,
        );
        assert_eq!(built.analysis, referral(Some("VLO"), 0, 0));
    }

    #[test]
    fn pnoise_referral_json_keys_only_when_on_after_integrated_output_variance() {
        // Off: the pre-referral block byte-for-byte (the pin in
        // `pnoise_json_block_is_absent_from_legacy_summaries_and_present_for_pnoise`
        // stays unmodified); on: exactly
        // `,"inputSource":"<p>","conversionSideband":<κ>,"integratedInputVariance":<v>`
        // appended after `integratedOutputVariance` at the end
        // of the pnoise block, presence-keyed (kappa=0 emits).
        let times = vec![0.0, 1e-3];
        let mut traces = BTreeMap::new();
        traces.insert("out".to_string(), vec![0.0, 1.0]);
        let sweep = || {
            transient_summary(&TransientSolution {
                times: times.clone(),
                traces: traces.clone(),
            })
        };
        let mut summary = endpoint_test_summary("pnoise", None, Some(sweep()));
        summary.pnoise = Some(endpoint_pnoise_block());
        let off = summary.to_json();
        assert!(
            off.contains("\"crossTermMaxFraction\":0.375,\"integratedOutputVariance\":0.25}"),
            "{off}"
        );
        assert!(!off.contains("\"inputSource\":"), "{off}");
        assert!(!off.contains("\"conversionSideband\":"), "{off}");
        assert!(!off.contains("\"integratedInputVariance\":"), "{off}");
        let block = summary.pnoise.as_mut().expect("endpoint block");
        block.input_source = Some("VG".to_string());
        block.conversion_sideband = -1;
        block.integrated_input_variance = Some(0.125);
        let on = summary.to_json();
        assert!(
            on.contains(
                "\"crossTermMaxFraction\":0.375,\"integratedOutputVariance\":0.25,\
                 \"inputSource\":\"VG\",\"conversionSideband\":-1,\
                 \"integratedInputVariance\":0.125}"
            ),
            "{on}"
        );
        // Presence-keyed: kappa=0 with a probe still emits all
        // three keys; a missing variance emits `null` (a real
        // referral-on run always carries `Some`).
        let block = summary.pnoise.as_mut().expect("endpoint block");
        block.conversion_sideband = 0;
        block.integrated_input_variance = None;
        let carrier = summary.to_json();
        assert!(
            carrier.contains(
                "\"inputSource\":\"VG\",\"conversionSideband\":0,\
                 \"integratedInputVariance\":null}"
            ),
            "{carrier}"
        );
    }

    #[test]
    fn pnoise_referral_resolve_checks_probe_like_pac_and_passes_blank_through() {
        // Mirror of `resolve_pac_input_source`'s existence check
        // in the noise voice, with NO PAC first-source default:
        // `None` untouched, a valid bound source name passes as
        // the stored bound name, an unknown/non-source name is
        // `unknown independent source '<name>'`, and a blank
        // `Some(..)` passes through unchanged for the core's
        // named blank-probe refusal at run time.
        let (circuit, period) = pnoise_resistive_circuit();
        let referral = |input_source: Option<&str>| Analysis::Pnoise {
            period,
            harmonics: 2,
            output_node: "out".to_string(),
            start_frequency: 300.0,
            stop_frequency: 1700.0,
            points: 2,
            trajectory_steps: 0,
            input_source: input_source.map(str::to_string),
            conversion_sideband: 0,
            autonomous: false,
        };
        assert_eq!(
            referral(None).resolve(&circuit).unwrap(),
            referral(None),
            "None (referral off) is untouched"
        );
        assert_eq!(
            referral(Some("VLO")).resolve(&circuit).unwrap(),
            referral(Some("VLO")),
            "a valid bound probe name passes as the stored bound name"
        );
        for blank in ["", "  "] {
            assert_eq!(
                referral(Some(blank)).resolve(&circuit).unwrap(),
                referral(Some(blank)),
                "blank Some({blank:?}) passes through to the core"
            );
        }
        for unknown in ["NOPE", "R1", "out"] {
            let error = referral(Some(unknown)).resolve(&circuit).unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
            assert_eq!(
                error.message(),
                format!("unknown independent source '{unknown}'"),
                "{unknown}"
            );
        }
    }

    #[test]
    fn pnoise_run_bound_referral_on_matches_off_and_op_and_persists_input_referred() {
        // End-to-end referral on vs off, same LTI resistive
        // fixture (`pnoise_resistive_circuit`, probe `VLO`,
        // kappa=0 carrier): `outputDensity` values unchanged
        // (exact persisted equality), the persisted second
        // signal `inputReferred` on the derived axis
        // (kappa=0: [300, 1700]), and the referred values vs OP
        // `Circuit::noise` input_referred within the IR-G1b
        // derived band — density rel <= 5e-9 (the 1e-12 S GMIN
        // shunt against ~1e-3 S branches perturbs a transfer
        // ~1e-9 relative, a density ~2e-9), gain^2 rel <= 1e-8
        // (2x the 5e-9 transfer band), referred total <= 2e-8.
        // A current-source probe run then pins the A^2/Hz unit
        // arm of `source_noise_unit`.
        const DENSITY_BAND: f64 = 5.0e-9;
        const GAIN2_BAND: f64 = 1.0e-8;
        const TOTAL_BAND: f64 = 2.0e-8;
        let root = package_unique_temp();
        ProjectStore::create(
            &root,
            "pnoise-referral-demo",
            icstudio_project::ObjectId::new(0x5555_6666_7777_8888, 0x9999_aaaa_bbbb_cccc),
        )
        .unwrap();
        let (circuit, period) = pnoise_resistive_circuit();
        let run_persisted = |analysis: &Analysis| {
            run_bound(
                &root,
                &circuit,
                "pnoise-referral-canonical",
                "pnoiserc",
                "open_demo_level1",
                analysis,
                AccuracyMode::Conservative,
                true,
                SolverKind::Dense,
                false,
                None,
                None,
                &BTreeMap::new(),
                &BTreeMap::new(),
            )
            .unwrap()
        };
        let off_analysis = pnoise_test_analysis(period, "out");
        let mut on_analysis = pnoise_test_analysis(period, "out");
        if let Analysis::Pnoise {
            input_source,
            conversion_sideband,
            ..
        } = &mut on_analysis
        {
            *input_source = Some("VLO".to_string());
            *conversion_sideband = 0;
        }
        let off = run_persisted(&off_analysis);
        let on = run_persisted(&on_analysis);
        println!("pnoise referral on summary: {}", on.to_json());
        assert_ne!(off.run_id(), on.run_id(), "referral folds the identity");
        // Summary referral fields (voltage probe).
        let counters = on.pnoise().expect("pnoise counters");
        assert_eq!(counters.input_source, Some("VLO".to_string()));
        assert_eq!(counters.conversion_sideband, 0);
        assert!(counters.integrated_input_variance.is_some());
        let off_counters = off.pnoise().expect("pnoise counters");
        assert_eq!(off_counters.input_source, None);
        assert_eq!(off_counters.conversion_sideband, 0);
        assert_eq!(off_counters.integrated_input_variance, None);
        // JSON: on gains the three keys (in order, after
        // integratedOutputVariance); off carries none of them.
        let json = on.to_json();
        let out_var = json.find("\"integratedOutputVariance\":").expect("out var");
        let in_src = json.find("\"inputSource\":\"VLO\"").expect("input source");
        let sb = json.find("\"conversionSideband\":0").expect("sideband");
        let in_var = json
            .find("\"integratedInputVariance\":")
            .expect("integrated input");
        assert!(
            out_var < in_src && in_src < sb && sb < in_var,
            "referral key order in {json}"
        );
        let off_json = off.to_json();
        assert!(!off_json.contains("\"inputSource\":"), "{off_json}");
        assert!(!off_json.contains("\"conversionSideband\":"), "{off_json}");
        assert!(
            !off_json.contains("\"integratedInputVariance\":"),
            "{off_json}"
        );
        // Sweep preview: outputDensity unchanged; second signal
        // index-aligned on the OUTPUT axis (preview x = f_out,i,
        // carrying referred[i], whose normative frequency is
        // f_in,i — coincident at kappa=0).
        let on_sweep = on.sweep().expect("on sweep");
        let off_sweep = off.sweep().expect("off sweep");
        assert_eq!(on_sweep.signals.len(), 2);
        assert_eq!(off_sweep.signals.len(), 1);
        assert_eq!(on_sweep.signals[0].name, "outputDensity");
        assert_eq!(
            on_sweep.signals[0].preview, off_sweep.signals[0].preview,
            "referral on must not change outputDensity preview values"
        );
        let referred_preview = &on_sweep.signals[1];
        assert_eq!(referred_preview.name, "inputReferred");
        assert_eq!(referred_preview.unit, "V^2/Hz");
        assert_eq!(
            referred_preview
                .preview
                .iter()
                .map(|&(f, _)| f)
                .collect::<Vec<_>>(),
            vec![300.0, 1700.0],
            "preview axis is the shared output axis (index-aligned)"
        );
        // Persisted: outputDensity identical off vs on; the
        // second signal on the derived axis.
        let off_stored = ResultStore::open(&results_root(&root).join(off.run_id())).unwrap();
        let on_stored = ResultStore::open(&results_root(&root).join(on.run_id())).unwrap();
        assert_eq!(off_stored.signals().len(), 1);
        assert_eq!(on_stored.signals().len(), 2);
        let off_density = off_stored
            .signals()
            .get("outputDensity")
            .expect("off outputDensity");
        let on_density = on_stored
            .signals()
            .get("outputDensity")
            .expect("on outputDensity");
        assert_eq!(on_density.unit, "V^2/Hz");
        assert_eq!(on_density.axis, vec![300.0, 1700.0]);
        assert_eq!(
            on_density.values, off_density.values,
            "referral on must not change persisted outputDensity values"
        );
        let persisted_referred = on_stored
            .signals()
            .get("inputReferred")
            .expect("persisted inputReferred");
        assert_eq!(persisted_referred.unit, "V^2/Hz");
        assert_eq!(
            persisted_referred.axis,
            vec![300.0, 1700.0],
            "persisted axis is the derived f_in axis (kappa=0)"
        );
        assert_eq!(
            persisted_referred.values,
            referred_preview
                .preview
                .iter()
                .map(|&(_, v)| v)
                .collect::<Vec<_>>()
        );
        assert_eq!(on_sweep.points, 2);
        assert_eq!(on_sweep.start, 300.0);
        assert_eq!(on_sweep.stop, 1700.0);
        // Integrated input variance = log-trapezoid of the
        // persisted referred values over the derived axis.
        let (f0, v0) = (persisted_referred.axis[0], persisted_referred.values[0]);
        let (f1, v1) = (persisted_referred.axis[1], persisted_referred.values[1]);
        let expected_integrated = 0.5 * (v0 * f0 + v1 * f1) * (f1 / f0).ln();
        let integrated = counters.integrated_input_variance.expect("integrated");
        assert!(
            (integrated - expected_integrated).abs() <= 1e-12 * expected_integrated,
            "integrated {integrated:e} vs persisted integral {expected_integrated:e}"
        );
        // Values vs OP noise (IR-G1b decomposition).
        let op = circuit.noise("out", "VLO", 300.0, 1700.0, 2).unwrap();
        assert_eq!(op.frequencies, vec![300.0, 1700.0]);
        for (index, &f) in op.frequencies.iter().enumerate() {
            let density_rel = (on_density.values[index] - op.output_density[index]).abs()
                / op.output_density[index];
            let gain2_pnoise = on_density.values[index] / persisted_referred.values[index];
            let gain2_op = op.output_density[index] / op.input_referred[index];
            let gain2_rel = (gain2_pnoise - gain2_op).abs() / gain2_op;
            let total_rel = (persisted_referred.values[index] - op.input_referred[index]).abs()
                / op.input_referred[index];
            println!(
                "referral e2e f={f}: density_rel={density_rel:e} (band {DENSITY_BAND:e}) \
                 gain2_rel={gain2_rel:e} (band {GAIN2_BAND:e}) \
                 total_rel={total_rel:e} (band {TOTAL_BAND:e})"
            );
            assert!(density_rel <= DENSITY_BAND, "density component at {f}");
            assert!(gain2_rel <= GAIN2_BAND, "gain^2 component at {f}");
            assert!(total_rel <= TOTAL_BAND, "referred total at {f}");
            assert!(persisted_referred.values[index] > 0.0);
        }
        let _ = std::fs::remove_dir_all(&root);

        // Current-source probe: unit A^2/Hz, values vs OP noise
        // referred to the same current probe (0 A DC probe on
        // `out` leaves the trajectory and densities unchanged).
        let root2 = package_unique_temp();
        let (mut circuit2, period2) = pnoise_resistive_circuit();
        let out_node = circuit2.node("out");
        let ground = circuit2.ground();
        circuit2.current_source("IPROBE", out_node, ground, 0.0);
        let mut current_analysis = pnoise_test_analysis(period2, "out");
        if let Analysis::Pnoise {
            input_source,
            conversion_sideband,
            ..
        } = &mut current_analysis
        {
            *input_source = Some("IPROBE".to_string());
            *conversion_sideband = 0;
        }
        let current_summary = run_bound_for_test(
            &root2,
            &circuit2,
            &current_analysis,
            AccuracyMode::Moderate,
            false,
        )
        .unwrap();
        println!(
            "pnoise current-probe referral summary: {}",
            current_summary.to_json()
        );
        let current_counters = current_summary.pnoise().expect("pnoise counters");
        assert_eq!(current_counters.input_source, Some("IPROBE".to_string()));
        assert!(current_counters.integrated_input_variance.is_some());
        let current_sweep = current_summary.sweep().expect("current sweep");
        assert_eq!(current_sweep.signals.len(), 2);
        assert_eq!(current_sweep.signals[1].name, "inputReferred");
        assert_eq!(current_sweep.signals[1].unit, "A^2/Hz");
        let op_current = circuit2.noise("out", "IPROBE", 300.0, 1700.0, 2).unwrap();
        for (index, &(_, value)) in current_sweep.signals[1].preview.iter().enumerate() {
            let total_rel =
                (value - op_current.input_referred[index]).abs() / op_current.input_referred[index];
            println!(
                "referral current-probe idx={index}: referred={value:e} \
                 op={:e} total_rel={total_rel:e} (band {TOTAL_BAND:e})",
                op_current.input_referred[index]
            );
            assert!(value > 0.0 && value.is_finite());
            assert!(total_rel <= TOTAL_BAND, "current-probe total at {index}");
        }
        let _ = std::fs::remove_dir_all(&root2);
    }

    #[test]
    fn pnoise_run_bound_referral_named_refusals_surface() {
        // Core referral refusals surface by name as runtime
        // errors through the arm: blank probe, kappa without a
        // probe, derived f_in <= 0, derived-axis DC crossing,
        // zero gain at the ground output node, and the referral
        // work cap x2 on a 42-unknown ladder (block 882 at
        // H=10: 2 points x 882^3 x2 = 2744515872 > 2e9, refused
        // before any trajectory work). The generic adaptive
        // guard is unchanged for a referral-carrying analysis.
        let root = package_unique_temp();
        let (circuit, period) = pnoise_resistive_circuit();
        let make = |output_node: &str,
                    start: f64,
                    stop: f64,
                    points: usize,
                    harmonics: usize,
                    input_source: Option<String>,
                    kappa: i32| Analysis::Pnoise {
            period,
            harmonics,
            output_node: output_node.to_string(),
            start_frequency: start,
            stop_frequency: stop,
            points,
            trajectory_steps: 0,
            autonomous: false,
            input_source,
            conversion_sideband: kappa,
        };
        // Blank probe: resolve passes it through, core names it.
        for blank in ["", "  "] {
            let error = run_bound_for_test(
                &root,
                &circuit,
                &make("out", 300.0, 1700.0, 2, 2, Some(blank.to_string()), 0),
                AccuracyMode::Moderate,
                false,
            )
            .unwrap_err();
            assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
            assert!(
                error.message().contains("input_source is required"),
                "blank {blank:?}: {error}"
            );
        }
        // Kappa without a probe: the pair is never defaulted.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &make("out", 300.0, 1700.0, 2, 2, None, -1),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error
                .message()
                .contains("conversion_sideband requires input_source"),
            "{error}"
        );
        // Derived f_in <= 0 named on the conversion axis:
        // f_out=300, kappa=+1, f0=1000 gives f_in=-700.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &make("out", 300.0, 300.0, 1, 2, Some("VLO".to_string()), 1),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error.message().contains("derived input frequency") && error.message().contains("-7e2"),
            "{error}"
        );
        // Derived-axis DC crossing: f_out=10000 clears the
        // output axis at H=5, kappa=+5 derives f_in=5000,
        // which crosses DC at k=-5 on the conversion axis.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &make("out", 10_000.0, 10_000.0, 1, 5, Some("VLO".to_string()), 5),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error.message().contains("PNoise conversion") && error.message().contains("crosses DC"),
            "{error}"
        );
        // Zero gain: the ground output node hears nothing from
        // any probe, so the referral quotient is named-refused.
        let error = run_bound_for_test(
            &root,
            &circuit,
            &make("0", 300.0, 1700.0, 2, 2, Some("VLO".to_string()), 0),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error.message().contains("input referral has zero gain"),
            "{error}"
        );
        // Work cap x2: 41 non-ground ladder nodes + the VLO
        // branch = 42 unknowns, block 882 at H=10.
        let mut ladder = Circuit::new();
        let mut previous = ladder.node("n0");
        let ground_l = ladder.ground();
        ladder.voltage_waveform(
            "VLO",
            previous,
            ground_l,
            crate::Waveform::Sine {
                offset: 0.0,
                amplitude: 2.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        for index in 1..=40 {
            let node = ladder.node(&format!("n{index}"));
            ladder.resistor(&format!("R{index}"), previous, node, 1_000.0);
            previous = node;
        }
        let last = format!("n{}", 40);
        let error = run_bound_for_test(
            &root,
            &ladder,
            &make(&last, 900.0, 1700.0, 2, 10, Some("VLO".to_string()), 0),
            AccuracyMode::Moderate,
            false,
        )
        .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Runtime, "{error}");
        assert!(
            error.message().contains("work estimate")
                && error.message().contains("2744515872")
                && error.message().contains("(1 + referral) = x2, referral on"),
            "{error}"
        );
        // Adaptive guard unchanged (generic, request error) for
        // a referral-carrying analysis, direct and via run_bound.
        let referral = make("out", 300.0, 1700.0, 2, 2, Some("VLO".to_string()), 0);
        let direct = validate_adaptive(true, &referral).unwrap_err();
        assert_eq!(direct.kind(), SimulationErrorKind::Request);
        assert!(
            direct
                .message()
                .contains("adaptive is only supported for tran"),
            "{}",
            direct.message()
        );
        let error = run_bound_for_test(&root, &circuit, &referral, AccuracyMode::Moderate, true)
            .unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Request, "{error}");
        assert!(
            error
                .message()
                .contains("adaptive is only supported for tran"),
            "{error}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
