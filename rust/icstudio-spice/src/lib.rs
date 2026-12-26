//! Native circuit simulator: modified nodal analysis, Newton iteration, and
//! operating-point, DC, AC, and transient (fixed-step and LTE-adaptive)
//! analyses.
//!
//! This is the independent M2 reference engine (not an adapter): it solves the
//! circuit itself with exact IEEE-754 arithmetic, a dense LU factorisation by
//! default (with a selectable sparse BiCGStab/ILU(0) path, [`SolverKind`]), and
//! companion models for reactive elements. Device models are intentionally
//! bounded: a Shockley diode, a Level-1 (Shichman-Hodges) MOSFET with
//! documented charge-conservative gate/junction capacitances, and the
//! clean-room BSIM4-class subset from `icstudio-models` (Level-1-style
//! terminal charges from the subset Cox/threshold).
//!
//! The engine is a reference implementation. A bounded Verilog-A behavioural
//! subset is provided by [`veriloga`] ([`Circuit::verilog_a`]); full compact
//! models and the complete Verilog-A language arrive in later milestones.
//!
//! # Temperature
//!
//! A circuit temperature ([`Circuit::set_temperature_k`]) is threaded only to
//! the evaluators that consume one: the BSIM4-subset card (its `KT1`/`UTE`
//! threshold and mobility shifts and its thermal voltage, evaluated at the
//! circuit temperature instead of the card's own `temperature_k` for the
//! run), Verilog-A `$temperature`/`$vt`, the default noise thermal terms
//! (`4 k T`), the Level-1 card's optional `kt1`/`ute` coefficients, and
//! the Shockley diode's optional `xti` saturation-current exponent. With
//! no circuit temperature set, BSIM cards keep their own card temperature
//! and the other evaluators use the nominal 300.15 K
//! (`NOMINAL_TEMPERATURE_K` in `icstudio-models`), exactly as before. The
//! Level-1 and diode coefficients default to zero (disabled), the diode's
//! explicit `thermal_voltage` card field is never rescaled, and linear
//! elements have no temperature coefficients, so a default card is
//! unaffected by a circuit temperature by construction: no temperature
//! effect is applied where a model does not define one.
//!
//! External ngspice/Xyce engines are available through [`oracle`] as optional,
//! process-isolated corroboration only: the native engine here is authoritative
//! (constitution §15.3 and §26), and an oracle is skipped when its binary is
//! absent.

pub mod accuracy;
pub mod adaptive;
pub mod ams;
pub mod complex;
pub mod digital;
pub mod fastspice;
pub mod hb;
pub mod linalg;
pub mod netlist;
pub mod noise;
pub mod oracle;
pub mod pac;
pub mod pnoise;
pub mod pss;
pub mod rf;
pub mod simulate;
pub mod verilog;
pub mod veriloga;

pub use accuracy::{AccuracyMode, AccuracySettings};
pub use adaptive::{AdaptiveOptions, AdaptiveTransientSolution};
pub use ams::{AMS_MAX_EVENTS, AmsBridge, AmsDirection, AmsResult, ams_cosim, ams_cosim_with_cap};
pub use digital::{
    DEFAULT_MAX_EVENTS, Dff, DigitalCircuit, DigitalError, DigitalSimulator, DigitalTrace, Gate,
    GateKind, Logic, MAX_EVENTS_LIMIT,
};
pub use fastspice::{
    Block, BlockSummary, FastSpiceOutcome, FastSpiceReport, Group, MAX_REPORT_BLOCKS, Partitioning,
    RepeatedInstances,
};
pub use hb::{HbOptions, HbSolution};
pub use netlist::{
    ExtractedModels, expand_lib_directives, extract_deck_models, from_netlist,
    from_netlist_with_model_package, from_netlist_with_verilog_a, merge_extracted_models,
    parse_bsim4_model_card, parse_diode_model_card, parse_level1_model_card, parse_spice_value,
    parse_waveform,
};
pub use noise::{NoiseParameters, NoiseResult};
pub use oracle::{
    OracleEngine, OracleReport, available, find_binary, run_operating_point, sanitized_node_names,
};
pub use pac::{PacOptions, PacSolution, PacTrajectory, PxfOptions, PxfSolution};
pub use pnoise::{PnoiseOptions, PnoiseSolution};
pub use pss::{AutonomousPssOptions, PssOptions, PssSolution};
pub use rf::Sparams;
pub use simulate::{
    AdaptiveSummary, Analysis, DEFAULT_DEVICE_PACKAGE, DEFAULT_MODEL_PACKAGE, DcSummary, HbSummary,
    MAX_SUMMARY_NODES, MAX_SUMMARY_POINTS, MAX_SUMMARY_SIGNALS, NoiseSummary, PacSummary,
    PnoiseSummary, PssSummary, PxfSummary, SOLVER, SOLVER_VERSION, SignalSummary, SimulationError,
    SimulationErrorKind, SimulationRequest, SimulationSummary, SweepSummary,
    UNVERSIONED_PROJECT_ID, VOLTAGE_DIGITS, ac_node_magnitude, adaptive_options_for_accuracy,
    build_run_manifest, dc_endpoint_node_voltage, device_model_package, device_package,
    hb_endpoint_node_voltage, load_circuit, load_circuit_with_device_package, mosfet_model,
    noise_node_density, pac_k0_node_magnitude, pnoise_node_density, pnoise_referred_density,
    pss_endpoint_node_voltage, pxf_first_k0_node_magnitude, results_root, run_identity,
    run_netlist_simulation, run_netlist_simulation_with_device_package,
    run_netlist_simulation_with_solver, run_netlist_simulation_with_supply,
    run_netlist_simulation_with_supply_and_verilog_a,
    run_netlist_simulation_with_supply_verilog_a_and_device_package,
    run_netlist_simulation_with_temperature, run_simulation, run_simulation_with_accuracy,
    run_simulation_with_accuracy_and_device_package, run_simulation_with_device_package,
    schematic_library, significant, tran_endpoint_node_voltage,
};
pub use verilog::{VerilogError, parse_verilog};
pub use veriloga::{
    Evaluation as VerilogAEvaluation, Module as VerilogAModule, VerilogAError,
    parse_module as parse_verilog_a,
};

use std::collections::{BTreeMap, HashMap};

pub use complex::Complex;

use linalg::{Matrix, SparseMatrix, solve_complex, solve_with_kind};

pub use linalg::SolverKind;

/// Simulator error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimError(pub String);

impl std::fmt::Display for SimError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SimError {}

impl From<String> for SimError {
    fn from(message: String) -> Self {
        SimError(message)
    }
}

/// Minimum shunt conductance from every node to ground.
pub(crate) const GMIN: f64 = 1e-12;
/// First shunt conductance of gmin stepping: large enough to pin a floating
/// CMOS node, reduced by decades down to [`GMIN`].
const GMIN_START: f64 = 1e-3;
/// Largest gate-source or drain-source voltage change one Newton iteration may
/// present to a MOSFET (fetlim-style limiting), in volts.
const FETLIM_MAX_STEP: f64 = 0.5;
/// Largest per-iteration move of a Verilog-A terminal voltage during Newton
/// limiting, in volts. The evaluation point is tracked per instance, so a
/// stiff exponential is never evaluated far beyond its previously accepted
/// point.
const VERILOG_A_MAX_STEP: f64 = 0.5;

fn invalid(message: impl Into<String>) -> SimError {
    SimError(message.into())
}

fn format_newton_failure(base: &str, source_time: Option<f64>, worst_node: Option<&str>) -> String {
    let mut message = base.to_string();
    if let Some(time) = source_time {
        message.push_str(&format!(" at t = {time:e} s"));
    }
    if let Some(node) = worst_node {
        message.push_str(&format!(" (worst node: '{node}')"));
    }
    message
}

/// Device-model cards (MOSFET polarity, cards, charges, and the
/// Shockley diode card).
///
/// Re-exported from `icstudio-models`, where the card data lives, so
/// `icstudio_spice::DiodeModel` (and the other card paths) keep working.
pub use icstudio_models::{Bsim4Subset, DiodeModel, MosfetCharges, MosfetKind, MosfetModel};

/// Time-domain source waveform for transient analysis.
#[derive(Debug, Clone, PartialEq)]
pub enum Waveform {
    /// Trapezoidal pulse: initial value, then pulsed value, with rise/fall and a period.
    Pulse {
        initial: f64,
        pulsed: f64,
        delay: f64,
        rise: f64,
        fall: f64,
        width: f64,
        period: f64,
    },
    /// Damped sine: `offset + amplitude * exp(-damping t) * sin(2 pi f t)` after `delay`.
    Sine {
        offset: f64,
        amplitude: f64,
        frequency: f64,
        delay: f64,
        damping: f64,
    },
    /// Piecewise-linear (PWL) source: `(time, value)` points in seconds and
    /// source units (volts or amperes).
    ///
    /// Evaluation is standard SPICE piecewise-linear interpolation: the value
    /// is linearly interpolated between neighbouring points; before the first
    /// point the first value is held, and after the last point the last value
    /// is held. Points must contain at least two entries, with finite times
    /// and values and strictly increasing times; [`Waveform::pwl`] and the
    /// netlist parsers enforce that, while [`Waveform::value`] also behaves
    /// sanely (holds the single value, or zero when empty) on a directly
    /// constructed degenerate table.
    ///
    /// Operating-point/DC semantics are the same as every other waveform:
    /// a PWL source contributes its value at `t = 0` (interpolated or held
    /// per the rules above), because the DC value stamped at construction is
    /// `value(0.0)`; a DC sweep of the source itself sweeps that DC value,
    /// as it does for pulse/sine sources. Transient analyses (fixed-step and
    /// adaptive alike) stamp the interpolated value at each step end through
    /// the shared source-stamping path and land integration steps exactly on
    /// source breakpoints (see [`Waveform::breakpoints_until`]), so a step
    /// never straddles a PWL kink or a pulse edge.
    Pwl {
        /// `(time, value)` breakpoints, in increasing time order.
        points: Vec<(f64, f64)>,
    },
}

/// Validates a PWL point table: at least two points, finite times and
/// values, and strictly increasing times. Every failure names the rule it
/// broke and the offending point.
pub(crate) fn validate_pwl_points(points: &[(f64, f64)]) -> Result<(), SimError> {
    if points.len() < 2 {
        return Err(invalid(format!(
            "pwl waveform needs at least 2 points, got {}",
            points.len()
        )));
    }
    for (index, &(time, value)) in points.iter().enumerate() {
        if !time.is_finite() || !value.is_finite() {
            return Err(invalid(format!(
                "pwl waveform point {index} has a non-finite time or value ({time}, {value})"
            )));
        }
        if index > 0 && time <= points[index - 1].0 {
            return Err(invalid(format!(
                "pwl waveform times must be strictly increasing: point {index} time {time} \
                 does not follow point {} time {}",
                index - 1,
                points[index - 1].0
            )));
        }
    }
    Ok(())
}

/// Adds `time` to `breakpoints` when it is a finite time in `(0, stop]`.
fn push_breakpoint(breakpoints: &mut Vec<f64>, time: f64, stop: f64) {
    if time.is_finite() && time > 0.0 && time <= stop {
        breakpoints.push(time);
    }
}

/// Sorts breakpoint times ascending and removes duplicates.
fn sort_dedup_breakpoints(breakpoints: &mut Vec<f64>) {
    breakpoints.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    breakpoints.dedup();
}

/// Clamps a proposed step end `target` down to the next source breakpoint
/// strictly after `current`, when that breakpoint shortens the step.
///
/// The search is strictly greater than `current`, so a breakpoint exactly
/// at `current` never produces a zero-length step, and a breakpoint at or
/// beyond `target` leaves the step unchanged (landing on a breakpoint is
/// already exact, and a step is never lengthened).
pub(crate) fn clamp_to_next_breakpoint(current: f64, target: f64, breakpoints: &[f64]) -> f64 {
    // Skip breakpoints within floating-point rounding dust of `current` or
    // `target` (such as `50 * 2e-11 = 9.999999999999999e-10` vs `1e-9`), which
    // would otherwise create an ~1e-25 s step where `C/h` explodes.
    let span = (target - current).abs();
    let dust = 1e-12 * current.abs().max(target.abs()).max(span);
    let index = breakpoints.partition_point(|&bp| bp <= current + dust);
    match breakpoints.get(index) {
        Some(&bp) if bp + dust < target => bp,
        _ => target,
    }
}

/// One precomputed integration step of a fixed-step window: its absolute
/// target time, its (possibly breakpoint-shortened) size, and whether an
/// output sample is emitted at its end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct WindowStep {
    pub(crate) target: f64,
    pub(crate) time_step: f64,
    pub(crate) emit: bool,
}

/// Which step solver [`Circuit::integrate_window`] runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowNumerics {
    /// The historical fixed-transient path: the gmin-ladder robust step.
    LegacyRobust,
    /// A single direct Newton solve per step (the PSS period map).
    Direct,
}

/// Outcome of [`Circuit::integrate_window`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct WindowOutcome {
    /// Final unknown vector.
    pub(crate) x: Vec<f64>,
    /// Committed Verilog-A dynamic state at the final point.
    pub(crate) committed: Vec<Option<BTreeMap<veriloga::Position, f64>>>,
    /// Total Newton iterations across every step.
    pub(crate) iterations: usize,
    /// Branch-current KCL term scales captured at the final step (empty on
    /// the legacy-robust path, which does not need them).
    pub(crate) branch_scales: Vec<f64>,
}

/// Precomputes the fixed-step schedule from `t_start` through every absolute
/// output time in `output_times`, subdividing each output interval at source
/// breakpoints. The step ending on an output time is flagged `emit`; the
/// shortened breakpoint steps inside an interval are internal only, exactly
/// as the fixed-step transient has always behaved.
pub(crate) fn fixed_window_schedule(
    t_start: f64,
    output_times: &[f64],
    breakpoints: &[f64],
) -> Vec<WindowStep> {
    let mut schedule = Vec::new();
    let mut t_prev = t_start;
    for &output_time in output_times {
        while t_prev < output_time {
            let target = clamp_to_next_breakpoint(t_prev, output_time, breakpoints);
            let h = target - t_prev;
            if h.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                // Unreachable through the strictly-greater search in
                // `clamp_to_next_breakpoint`; guarded so a breakpoint at
                // the current time can never spin a zero-length step.
                break;
            }
            schedule.push(WindowStep {
                target,
                time_step: h,
                emit: target == output_time,
            });
            t_prev = target;
        }
    }
    schedule
}

impl Waveform {
    /// Builds a piecewise-linear waveform from `(time, value)` points.
    ///
    /// Validates the table (see [`validate_pwl_points`]): at least two
    /// points, finite times and values, strictly increasing times.
    pub fn pwl(points: Vec<(f64, f64)>) -> Result<Waveform, SimError> {
        validate_pwl_points(&points)?;
        Ok(Waveform::Pwl { points })
    }

    /// Breakpoint times of this waveform in `(0, stop]`, sorted ascending
    /// and de-duplicated.
    ///
    /// These are the times at which the waveform's slope (or value) changes
    /// discontinuously, so a transient step that lands exactly on the next
    /// breakpoint never straddles a kink:
    ///
    /// - [`Waveform::Pwl`]: the point times in range. Points with a
    ///   non-finite time or value, or outside `(0, stop]`, are skipped (a
    ///   directly constructed table may be degenerate; validated tables
    ///   from [`Waveform::pwl`] are not).
    /// - [`Waveform::Pulse`]: the four edges `delay`, `delay + rise`,
    ///   `delay + rise + width`, and `delay + rise + width + fall`, repeated
    ///   once per period (`+ period` each repetition) while in range. A
    ///   period `<= 0` means no repeats beyond the first set. Zero-length
    ///   rise/fall/width segments collapse onto the neighbouring edge and
    ///   de-duplicate away.
    /// - [`Waveform::Sine`]: empty. Sine is smooth on `(0, stop]`, so it has
    ///   no breakpoints. There is no DC or step waveform variant in this
    ///   enum: a plain DC source carries no waveform (`waveform: None` on
    ///   the source element) and likewise contributes no breakpoints (see
    ///   [`Circuit::source_breakpoints_until`]).
    ///
    /// Degenerate inputs yield no breakpoints: a non-finite or
    /// non-positive `stop`, and for a pulse a non-finite (except an
    /// infinite `period`, which simply never repeats) or negative
    /// `delay`, `rise`, `fall`, or `width`, or a NaN `period`.
    pub fn breakpoints_until(&self, stop: f64) -> Vec<f64> {
        if !stop.is_finite() || stop <= 0.0 {
            return Vec::new();
        }
        let mut breakpoints = Vec::new();
        match self {
            Waveform::Pulse {
                delay,
                rise,
                fall,
                width,
                period,
                ..
            } => {
                let (delay, rise, fall, width, period) = (*delay, *rise, *fall, *width, *period);
                // `period <= 0` (or infinite) is not degenerate: it means
                // no repeats beyond the first set, handled below. A NaN
                // period makes the repetition undefined.
                if period.is_nan()
                    || [delay, rise, fall, width]
                        .iter()
                        .any(|t| !t.is_finite() || *t < 0.0)
                {
                    return Vec::new();
                }
                let edges = [
                    delay,
                    delay + rise,
                    delay + rise + width,
                    delay + rise + width + fall,
                ];
                // NaN was rejected above, so a non-finite period here is
                // infinite and likewise never repeats.
                if !period.is_finite() || period <= 0.0 {
                    for edge in edges {
                        push_breakpoint(&mut breakpoints, edge, stop);
                    }
                } else {
                    // One set of edges per period while within `stop`. The
                    // offset is computed by multiplication (not accumulated)
                    // and the loop stops as soon as the first edge of a
                    // period passes `stop`, or the offset stops advancing
                    // (a period too small to move the sum).
                    let mut repetition = 0usize;
                    loop {
                        let offset = repetition as f64 * period;
                        if !offset.is_finite() || edges[0] + offset > stop {
                            break;
                        }
                        for edge in edges {
                            push_breakpoint(&mut breakpoints, edge + offset, stop);
                        }
                        repetition += 1;
                        if repetition as f64 * period == offset {
                            break;
                        }
                    }
                }
            }
            Waveform::Sine { .. } => {}
            Waveform::Pwl { points } => {
                for &(time, value) in points {
                    if value.is_finite() {
                        push_breakpoint(&mut breakpoints, time, stop);
                    }
                }
            }
        }
        sort_dedup_breakpoints(&mut breakpoints);
        breakpoints
    }

    /// Source value at `time` (seconds).
    pub fn value(&self, time: f64) -> f64 {
        match self {
            Waveform::Pulse {
                initial,
                pulsed,
                delay,
                rise,
                fall,
                width,
                period,
            } => {
                let (initial, pulsed, delay, rise, fall, width, period) =
                    (*initial, *pulsed, *delay, *rise, *fall, *width, *period);
                let mut t = time - delay;
                if t < 0.0 {
                    return initial;
                }
                if period > 0.0 {
                    t %= period;
                }
                if rise > 0.0 && t < rise {
                    return initial + (pulsed - initial) * t / rise;
                }
                let after_rise = t - rise;
                if after_rise < width {
                    return pulsed;
                }
                let after_width = after_rise - width;
                if fall > 0.0 && after_width < fall {
                    return pulsed + (initial - pulsed) * after_width / fall;
                }
                initial
            }
            Waveform::Sine {
                offset,
                amplitude,
                frequency,
                delay,
                damping,
            } => {
                let (offset, amplitude, frequency, delay, damping) =
                    (*offset, *amplitude, *frequency, *delay, *damping);
                let t = time - delay;
                if t < 0.0 {
                    return offset;
                }
                offset
                    + amplitude
                        * (-damping * t).exp()
                        * (2.0 * std::f64::consts::PI * frequency * t).sin()
            }
            Waveform::Pwl { points } => {
                // Defensive holds for a directly constructed degenerate
                // table (the parsers and `Waveform::pwl` reject these):
                // empty reads as zero, a single point holds everywhere.
                let Some(&(first_time, first_value)) = points.first() else {
                    return 0.0;
                };
                // Before the first point (and exactly at it) hold the first
                // value; a NaN time holds it too.
                if time <= first_time || time.is_nan() {
                    return first_value;
                }
                let Some(&(last_time, last_value)) = points.last() else {
                    return first_value;
                };
                // After the last point (and exactly at it) hold the last value.
                if time >= last_time {
                    return last_value;
                }
                // First point at or after `time`; the guards above put it in
                // `1..points.len()` for a validated (increasing) table.
                let index = points.partition_point(|&(point_time, _)| point_time < time);
                if index == 0 {
                    return first_value;
                }
                if index >= points.len() {
                    return last_value;
                }
                let (t0, v0) = points[index - 1];
                let (t1, v1) = points[index];
                if t1.partial_cmp(&t0) != Some(std::cmp::Ordering::Greater) {
                    // Degenerate segment (only from an unvalidated table):
                    // take the later value rather than dividing by zero.
                    return v1;
                }
                v0 + (v1 - v0) * (time - t0) / (t1 - t0)
            }
        }
    }
}

/// One circuit element. Nodes are indices into [`Circuit`]'s node table; index
/// zero is always ground.
#[derive(Debug, Clone, PartialEq)]
pub enum Element {
    Resistor {
        name: String,
        a: usize,
        b: usize,
        resistance: f64,
    },
    Capacitor {
        name: String,
        a: usize,
        b: usize,
        capacitance: f64,
    },
    Inductor {
        name: String,
        a: usize,
        b: usize,
        inductance: f64,
    },
    VoltageSource {
        name: String,
        positive: usize,
        negative: usize,
        dc: f64,
        ac: Complex,
        waveform: Option<Waveform>,
    },
    CurrentSource {
        name: String,
        positive: usize,
        negative: usize,
        dc: f64,
        ac: Complex,
        waveform: Option<Waveform>,
    },
    Diode {
        name: String,
        anode: usize,
        cathode: usize,
        model: DiodeModel,
    },
    Mosfet {
        name: String,
        drain: usize,
        gate: usize,
        source: usize,
        bulk: usize,
        width: f64,
        length: f64,
        model: MosfetModel,
    },
    /// MOSFET evaluated by the BSIM4-class subset card in `icstudio-models`.
    ///
    /// Terminals follow the same `drain, gate, source, bulk` convention as
    /// [`Element::Mosfet`]; the card's own `kind` carries the polarity
    /// (the model mirrors PMOS biases/currents/charges internally), and
    /// the model itself swaps drain and source internally for negative
    /// forward `Vds` (reverse mode).
    Bsim4Mosfet {
        name: String,
        drain: usize,
        gate: usize,
        source: usize,
        bulk: usize,
        card: Bsim4Subset,
    },
    /// A Verilog-A module instance evaluated by the bounded front end in
    /// [`crate::veriloga`].
    ///
    /// `terminals[i]` is the circuit node connected to module terminal `i`,
    /// in the module's declaration order, and `parameters` overrides declared
    /// parameter defaults. Contributions are stamped as a nonlinear
    /// current-plus-conductance element at every Newton iteration.
    VerilogA {
        name: String,
        terminals: Vec<usize>,
        parameters: BTreeMap<String, f64>,
        module: veriloga::Module,
    },
}

impl Element {
    pub fn name(&self) -> &str {
        match self {
            Element::Resistor { name, .. }
            | Element::Capacitor { name, .. }
            | Element::Inductor { name, .. }
            | Element::VoltageSource { name, .. }
            | Element::CurrentSource { name, .. }
            | Element::Diode { name, .. }
            | Element::Mosfet { name, .. }
            | Element::Bsim4Mosfet { name, .. }
            | Element::VerilogA { name, .. } => name,
        }
    }

    fn is_branch(&self) -> bool {
        matches!(
            self,
            Element::VoltageSource { .. } | Element::Inductor { .. }
        )
    }
}

/// A circuit under analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct Circuit {
    node_names: Vec<String>,
    node_index: HashMap<String, usize>,
    elements: Vec<Element>,
    solver: SolverKind,
    /// Optional simulation temperature in kelvin; `None` is the historical
    /// behaviour (see [`Circuit::set_temperature_k`]).
    temperature_k: Option<f64>,
}

impl Default for Circuit {
    fn default() -> Self {
        Self::new()
    }
}

impl Circuit {
    /// An empty circuit with only the ground node (`"0"`).
    pub fn new() -> Self {
        let mut node_index = HashMap::new();
        node_index.insert("0".to_string(), 0);
        Circuit {
            node_names: vec!["0".to_string()],
            node_index,
            elements: Vec::new(),
            solver: SolverKind::default(),
            temperature_k: None,
        }
    }

    /// The real linear solver used by the Newton loop ([`SolverKind::Dense`]
    /// unless changed with [`Circuit::set_solver`]).
    pub fn solver(&self) -> SolverKind {
        self.solver
    }

    /// Selects the real linear solver for subsequent analyses.
    ///
    /// [`SolverKind::Sparse`] runs BiCGStab with an ILU(0) preconditioner and
    /// falls back to dense LU when it does not converge;
    /// [`SolverKind::SparseLu`] runs a direct sparse LU whose symbolic
    /// factorisation is reused across Newton iterations of one pattern, with
    /// the same dense fallback when a frozen pivot fails. AC and noise
    /// analysis stay on the dense complex solve. The default is
    /// [`SolverKind::Dense`].
    pub fn set_solver(&mut self, solver: SolverKind) {
        self.solver = solver;
    }

    /// Builder form of [`Circuit::set_solver`].
    pub fn with_solver(mut self, solver: SolverKind) -> Self {
        self.solver = solver;
        self
    }

    /// Simulation (device) temperature in kelvin, when one has been set
    /// with [`Circuit::set_temperature_k`]. `None` (the default) is the
    /// historical behaviour: BSIM4-subset cards evaluate at their own card
    /// `temperature_k`, and Verilog-A, the default noise terms, and the
    /// optional Level-1 `kt1`/`ute` and diode `xti` coefficients evaluate
    /// at the nominal 300.15 K (neutral for those coefficients).
    pub fn temperature_k(&self) -> Option<f64> {
        self.temperature_k
    }

    /// Sets (or clears, with `None`) the simulation temperature in kelvin
    /// for subsequent analyses.
    ///
    /// The temperature is threaded only to evaluators that consume one:
    /// BSIM4-subset cards (evaluated at this temperature instead of their
    /// card `temperature_k`; the stored cards are not mutated), Verilog-A
    /// `$temperature`/`$vt`, the default [`Circuit::noise`] thermal
    /// terms, Level-1 cards through their optional `kt1`/`ute`
    /// coefficients, and Shockley diodes through their optional `xti`
    /// saturation-current exponent (the diode's `thermal_voltage` card
    /// field itself is not rescaled). The Level-1 and diode coefficients
    /// default to zero/disabled and linear elements have no temperature
    /// coefficients, so default cards evaluate unchanged at any circuit
    /// temperature. Clearing with `None` restores the historical
    /// behaviour exactly (the temperature-aware evaluators then run at
    /// the nominal 300.15 K, which is neutral for every coefficient).
    ///
    /// A set temperature must be finite and positive.
    pub fn set_temperature_k(&mut self, temperature_k: Option<f64>) -> Result<&mut Self, SimError> {
        if let Some(temperature_k) = temperature_k
            && (!temperature_k.is_finite() || temperature_k <= 0.0)
        {
            return Err(invalid(format!(
                "temperature must be finite and positive (kelvin), got {temperature_k}"
            )));
        }
        self.temperature_k = temperature_k;
        Ok(self)
    }

    /// Overrides the DC value of the named voltage source with `dc`
    /// (volts), applied in place after the circuit has been bound.
    ///
    /// Precedence: this override is applied after binding, so it wins over
    /// the netlist's own DC value for the source, including a value produced
    /// by parameter substitution during binding. Only the DC component
    /// changes: the source's AC phasor is untouched, so an AC/noise analysis
    /// keeps the netlist phasor while its operating point moves. Any finite
    /// value is legal, including negative rails and an explicit `0.0`.
    ///
    /// Supply enters a simulation only as a voltage-source element's own
    /// value, so the caller names the source explicitly; there is no rail
    /// concept to guess at. The named source must exist and be a voltage
    /// source: an unknown name, or a name belonging to any other element
    /// kind (resistor, current source, device, ...), is a named error
    /// echoing the name. A source carrying a waveform (pulse, sine, or
    /// PWL) is refused by name instead of being half-overridden: its DC
    /// value seeds the operating point from the waveform at `t = 0` and a
    /// transient stamps the waveform itself, so silently replacing the DC
    /// would misstate both. A rejected override mutates nothing.
    pub fn set_named_source_dc(&mut self, name: &str, dc: f64) -> Result<(), SimulationError> {
        if !dc.is_finite() {
            return Err(SimulationError::request(format!(
                "supply voltage for source '{name}' must be finite, got {dc}"
            )));
        }
        let Some(index) = self
            .elements
            .iter()
            .position(|element| element.name() == name)
        else {
            return Err(SimulationError::runtime(format!(
                "unknown voltage source '{name}': no element with that name exists to override"
            )));
        };
        match &mut self.elements[index] {
            Element::VoltageSource {
                dc: slot, waveform, ..
            } => {
                if let Some(waveform) = waveform {
                    let kind = match waveform {
                        Waveform::Pulse { .. } => "pulse",
                        Waveform::Sine { .. } => "sine",
                        Waveform::Pwl { .. } => "pwl",
                    };
                    return Err(SimulationError::runtime(format!(
                        "cannot override the DC value of voltage source '{name}': it carries a \
                         {kind} waveform, so a supply override would be ambiguous; \
                         overriding waveform sources is refused"
                    )));
                }
                *slot = dc;
                Ok(())
            }
            other => {
                let kind = match other {
                    Element::Resistor { .. } => "a resistor",
                    Element::Capacitor { .. } => "a capacitor",
                    Element::Inductor { .. } => "an inductor",
                    Element::CurrentSource { .. } => "a current source",
                    Element::Diode { .. } => "a diode",
                    Element::Mosfet { .. } => "a MOSFET",
                    Element::Bsim4Mosfet { .. } => "a BSIM4 MOSFET",
                    Element::VerilogA { .. } => "a Verilog-A instance",
                    Element::VoltageSource { .. } => unreachable!("matched above"),
                };
                Err(SimulationError::runtime(format!(
                    "'{name}' is {kind}, not a voltage source: a supply override names a \
                     voltage source whose DC value it replaces"
                )))
            }
        }
    }

    /// Temperature for evaluators without a card temperature of their own
    /// (Verilog-A, default noise): the circuit temperature when set, else
    /// the nominal 300.15 K the engine has always used.
    pub(crate) fn effective_temperature_k(&self) -> f64 {
        self.temperature_k
            .unwrap_or(icstudio_models::NOMINAL_TEMPERATURE_K)
    }

    /// A BSIM4-subset card as evaluated under this circuit's temperature:
    /// at the circuit temperature when one is set, otherwise the card
    /// unchanged (including its own `temperature_k`).
    fn bsim4_card_at_temperature(&self, card: &Bsim4Subset) -> Bsim4Subset {
        match self.temperature_k {
            Some(temperature_k) => Bsim4Subset {
                temperature_k,
                ..*card
            },
            None => *card,
        }
    }

    /// Registers (or looks up) a node by name. `"0"` is always ground.
    pub fn node(&mut self, name: &str) -> usize {
        if let Some(index) = self.node_index.get(name) {
            return *index;
        }
        let index = self.node_names.len();
        self.node_names.push(name.to_string());
        self.node_index.insert(name.to_string(), index);
        index
    }

    /// Ground node index (always zero).
    pub fn ground(&self) -> usize {
        0
    }

    pub fn elements(&self) -> &[Element] {
        &self.elements
    }

    /// Mutable element access for experiment setup (source values, models).
    pub fn elements_mut(&mut self) -> &mut [Element] {
        &mut self.elements
    }

    pub fn node_names(&self) -> &[String] {
        &self.node_names
    }

    /// Bias values of every MOSFET at `solution`, in element order.
    pub fn mosfet_bias(&self, solution: &Solution) -> Vec<MosBias> {
        let temperature_k = self.effective_temperature_k();
        self.elements
            .iter()
            .filter_map(|element| {
                let (name, nodes, kind) = match element {
                    Element::Mosfet {
                        name,
                        drain,
                        gate,
                        source,
                        bulk,
                        model,
                        ..
                    } => (name, [drain, gate, source, bulk], model.kind),
                    Element::Bsim4Mosfet {
                        name,
                        drain,
                        gate,
                        source,
                        bulk,
                        card,
                    } => (name, [drain, gate, source, bulk], card.kind),
                    _ => return None,
                };
                let [vd, vg, vs, vb] = nodes.map(|node| solution.voltage_at(*node));
                let (vgs, vds, vbs) = (vg - vs, vd - vs, vb - vs);
                let polarity = match kind {
                    MosfetKind::Nmos => 1.0,
                    MosfetKind::Pmos => -1.0,
                };
                // The n-channel forward frame the model equations run in.
                let (mut fgs, mut fds, mut fbs) = (polarity * vgs, polarity * vds, polarity * vbs);
                let reversed = fds < 0.0;
                if reversed {
                    (fgs, fds, fbs) = (fgs - fds, -fds, fbs - fds);
                }
                let (point, vth, vdsat) = match element {
                    Element::Mosfet {
                        width,
                        length,
                        model,
                        ..
                    } => {
                        let point = mosfet_operating_point_at_temperature(
                            vd,
                            vg,
                            vs,
                            vb,
                            *width,
                            *length,
                            model,
                            temperature_k,
                        );
                        let vth = level1_threshold(fbs, model, temperature_k).0;
                        (point, vth, (fgs - vth).max(0.0))
                    }
                    Element::Bsim4Mosfet { card, .. } => {
                        let card = self.bsim4_card_at_temperature(card);
                        let point = bsim4_operating_point(vd, vg, vs, vb, &card);
                        // The card applies its equations behind `rds`.
                        let drop = point.current.abs() * card.rds;
                        let (igs, ids, ibs) = (fgs - 0.5 * drop, fds - drop, fbs - 0.5 * drop);
                        (fgs, fds) = (igs, ids);
                        (
                            point,
                            card.threshold_voltage(ids, ibs),
                            card.saturation_voltage(igs, ids, ibs),
                        )
                    }
                    _ => return None,
                };
                let region = if fgs <= vth {
                    MosRegion::Cutoff
                } else if fds < vdsat {
                    MosRegion::Triode
                } else {
                    MosRegion::Saturation
                };
                Some(MosBias {
                    name: name.clone(),
                    region,
                    reversed,
                    id: point.current,
                    vgs,
                    vds,
                    vbs,
                    vth: polarity * vth,
                    vdsat: polarity * vdsat,
                    gm: point.gm,
                    gds: point.gds,
                    gmb: point.gmb,
                })
            })
            .collect()
    }

    pub fn resistor(&mut self, name: &str, a: usize, b: usize, resistance: f64) -> &mut Self {
        assert!(resistance > 0.0, "resistance must be positive");
        self.push(Element::Resistor {
            name: name.to_string(),
            a,
            b,
            resistance,
        })
    }

    pub fn capacitor(&mut self, name: &str, a: usize, b: usize, capacitance: f64) -> &mut Self {
        assert!(capacitance > 0.0, "capacitance must be positive");
        self.push(Element::Capacitor {
            name: name.to_string(),
            a,
            b,
            capacitance,
        })
    }

    pub fn inductor(&mut self, name: &str, a: usize, b: usize, inductance: f64) -> &mut Self {
        assert!(inductance > 0.0, "inductance must be positive");
        self.push(Element::Inductor {
            name: name.to_string(),
            a,
            b,
            inductance,
        })
    }

    pub fn voltage_source(
        &mut self,
        name: &str,
        positive: usize,
        negative: usize,
        dc: f64,
    ) -> &mut Self {
        self.push(Element::VoltageSource {
            name: name.to_string(),
            positive,
            negative,
            dc,
            ac: Complex::ZERO,
            waveform: None,
        })
    }

    /// Voltage source driven by an arbitrary time-domain waveform during
    /// transient. The DC value seeds the operating point with the waveform's
    /// value at `t = 0`.
    pub fn voltage_waveform(
        &mut self,
        name: &str,
        positive: usize,
        negative: usize,
        waveform: Waveform,
    ) -> &mut Self {
        self.push(Element::VoltageSource {
            name: name.to_string(),
            positive,
            negative,
            dc: waveform.value(0.0),
            ac: Complex::ZERO,
            waveform: Some(waveform),
        })
    }

    /// Voltage source driven by a time-domain waveform during transient analysis.
    #[allow(clippy::too_many_arguments)]
    pub fn voltage_pulse(
        &mut self,
        name: &str,
        positive: usize,
        negative: usize,
        initial: f64,
        pulsed: f64,
        delay: f64,
        rise: f64,
        width: f64,
        period: f64,
    ) -> &mut Self {
        self.push(Element::VoltageSource {
            name: name.to_string(),
            positive,
            negative,
            dc: initial,
            ac: Complex::ZERO,
            waveform: Some(Waveform::Pulse {
                initial,
                pulsed,
                delay,
                rise,
                fall: rise,
                width,
                period,
            }),
        })
    }

    /// Current source driven by a trapezoidal pulse during transient.
    ///
    /// Mirrors [`Circuit::voltage_pulse`] (fall time equals rise time): the
    /// initial value seeds the operating point, and transient steps stamp
    /// the pulse value at each step end, landing exactly on its edges.
    #[allow(clippy::too_many_arguments)]
    pub fn current_pulse(
        &mut self,
        name: &str,
        positive: usize,
        negative: usize,
        initial: f64,
        pulsed: f64,
        delay: f64,
        rise: f64,
        width: f64,
        period: f64,
    ) -> &mut Self {
        self.push(Element::CurrentSource {
            name: name.to_string(),
            positive,
            negative,
            dc: initial,
            ac: Complex::ZERO,
            waveform: Some(Waveform::Pulse {
                initial,
                pulsed,
                delay,
                rise,
                fall: rise,
                width,
                period,
            }),
        })
    }

    /// Voltage source with both a DC value and an AC phasor.
    pub fn voltage_source_ac(
        &mut self,
        name: &str,
        positive: usize,
        negative: usize,
        dc: f64,
        ac: Complex,
    ) -> &mut Self {
        self.push(Element::VoltageSource {
            name: name.to_string(),
            positive,
            negative,
            dc,
            ac,
            waveform: None,
        })
    }

    pub fn current_source(
        &mut self,
        name: &str,
        positive: usize,
        negative: usize,
        dc: f64,
    ) -> &mut Self {
        self.push(Element::CurrentSource {
            name: name.to_string(),
            positive,
            negative,
            dc,
            ac: Complex::ZERO,
            waveform: None,
        })
    }

    /// Current source driven by an arbitrary time-domain waveform during
    /// transient, injecting the waveform's value into the positive node.
    ///
    /// Mirrors [`Circuit::voltage_waveform`]: the DC value seeds the
    /// operating point with the waveform's value at `t = 0` (for a PWL
    /// source, its interpolated or held value at `t = 0`), and transient
    /// steps stamp the value at each step end.
    pub fn current_waveform(
        &mut self,
        name: &str,
        positive: usize,
        negative: usize,
        waveform: Waveform,
    ) -> &mut Self {
        self.push(Element::CurrentSource {
            name: name.to_string(),
            positive,
            negative,
            dc: waveform.value(0.0),
            ac: Complex::ZERO,
            waveform: Some(waveform),
        })
    }

    /// Every source breakpoint in `(0, stop]` from all voltage and current
    /// sources carrying a waveform, sorted ascending and de-duplicated.
    ///
    /// Plain DC sources (`waveform: None`) and sine sources contribute
    /// none; see [`Waveform::breakpoints_until`]. Transient analyses clamp
    /// their integration steps to land exactly on these times.
    pub fn source_breakpoints_until(&self, stop: f64) -> Vec<f64> {
        let mut breakpoints = Vec::new();
        for element in &self.elements {
            let waveform = match element {
                Element::VoltageSource { waveform, .. }
                | Element::CurrentSource { waveform, .. } => waveform,
                _ => continue,
            };
            if let Some(waveform) = waveform {
                breakpoints.extend(waveform.breakpoints_until(stop));
            }
        }
        sort_dedup_breakpoints(&mut breakpoints);
        breakpoints
    }

    /// [`Circuit::source_breakpoints_until`] under the shorter name.
    pub fn breakpoints_until(&self, stop: f64) -> Vec<f64> {
        self.source_breakpoints_until(stop)
    }

    pub fn current_source_ac(
        &mut self,
        name: &str,
        positive: usize,
        negative: usize,
        dc: f64,
        ac: Complex,
    ) -> &mut Self {
        self.push(Element::CurrentSource {
            name: name.to_string(),
            positive,
            negative,
            dc,
            ac,
            waveform: None,
        })
    }

    /// Adds a Shockley diode. This builder is infallible by design (its
    /// signature carries no error channel), so no card validation runs
    /// here: a hand-built card with a non-positive or non-finite
    /// saturation current or emission coefficient is rejected by name at
    /// solve entry instead -- the operating-point stamp validates every
    /// diode card before it enters any evaluation (see
    /// `validate_diode_card`), and the AC stamp does the same.
    pub fn diode(
        &mut self,
        name: &str,
        anode: usize,
        cathode: usize,
        model: DiodeModel,
    ) -> &mut Self {
        self.push(Element::Diode {
            name: name.to_string(),
            anode,
            cathode,
            model,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn mosfet(
        &mut self,
        name: &str,
        drain: usize,
        gate: usize,
        source: usize,
        bulk: usize,
        width: f64,
        length: f64,
        model: MosfetModel,
    ) -> &mut Self {
        assert!(
            width > 0.0 && length > 0.0,
            "MOSFET dimensions must be positive"
        );
        self.push(Element::Mosfet {
            name: name.to_string(),
            drain,
            gate,
            source,
            bulk,
            width,
            length,
            model,
        })
    }

    /// Adds a MOSFET evaluated by a BSIM4-class subset card.
    ///
    /// Width and length come from the card (`card.width`, `card.length`);
    /// polarity comes from `card.kind` and is applied inside the card
    /// evaluation, so no caller-side mirroring is needed for PMOS. A card
    /// carrying a nonzero binning coefficient (see
    /// [`Bsim4Subset::binning_refusal`]) cannot be added: the subset
    /// implements no binning interpolation, so evaluating it would
    /// silently drop the coefficient. The netlist binder refuses such
    /// cards with a named error before reaching this builder; this
    /// assert is the programmatic-card guard, in the same
    /// programmer-error voice as the dimension assert below.
    #[allow(clippy::too_many_arguments)]
    pub fn bsim4_mosfet(
        &mut self,
        name: &str,
        drain: usize,
        gate: usize,
        source: usize,
        bulk: usize,
        card: Bsim4Subset,
    ) -> &mut Self {
        assert!(
            card.width > 0.0 && card.length > 0.0,
            "BSIM4 MOSFET dimensions must be positive"
        );
        if let Some((parameter, value)) = card.binning_refusal() {
            panic!(
                "BSIM4 MOSFET '{name}' carries nonzero binning coefficient {parameter}={value}: \
                 the BSIM4-subset evaluator implements no binning interpolation, \
                 so such a card must be refused at bind time, not evaluated"
            );
        }
        self.push(Element::Bsim4Mosfet {
            name: name.to_string(),
            drain,
            gate,
            source,
            bulk,
            card,
        })
    }

    /// Adds a Verilog-A module instance evaluated by the bounded front end.
    ///
    /// `terminals` maps module terminals to circuit nodes as
    /// `(terminal index, circuit node index)` pairs: every terminal of
    /// `module` must appear exactly once, and the node indices must already
    /// exist in the circuit. `parameters` overrides declared parameter
    /// defaults; unknown names and non-finite values are rejected. The module
    /// itself is validated first (see [`veriloga::Module::validate`]).
    ///
    /// The instance is a memoryless nonlinear element: its branch currents and
    /// Jacobian are stamped at every Newton iteration of operating-point,
    /// DC-sweep, and transient analyses, and it is linearised the same way for
    /// AC analysis.
    pub fn verilog_a(
        &mut self,
        instance_name: &str,
        module: &veriloga::Module,
        terminals: &[(usize, usize)],
        parameters: &BTreeMap<String, f64>,
    ) -> Result<&mut Self, SimError> {
        module
            .validate()
            .map_err(|error| SimError(format!("Verilog-A module '{}': {error}", module.name)))?;
        if instance_name.is_empty() {
            return Err(invalid("a Verilog-A instance needs a name"));
        }
        let mut mapping = vec![usize::MAX; module.terminals.len()];
        for &(terminal, node) in terminals {
            if terminal >= mapping.len() {
                return Err(invalid(format!(
                    "instance '{instance_name}' connects unknown terminal index {terminal}; module '{}' has {} terminal(s)",
                    module.name,
                    module.terminals.len()
                )));
            }
            if mapping[terminal] != usize::MAX {
                return Err(invalid(format!(
                    "instance '{instance_name}' connects terminal '{}' more than once",
                    module.terminals[terminal]
                )));
            }
            if node >= self.node_names.len() {
                return Err(invalid(format!(
                    "instance '{instance_name}' references unknown circuit node index {node}"
                )));
            }
            mapping[terminal] = node;
        }
        if let Some(terminal) = mapping.iter().position(|&node| node == usize::MAX) {
            return Err(invalid(format!(
                "instance '{instance_name}' does not connect terminal '{}'",
                module.terminals[terminal]
            )));
        }
        for (name, value) in parameters {
            if module.parameter_default(name).is_none() {
                return Err(invalid(format!(
                    "instance '{instance_name}' sets unknown parameter '{name}' of module '{}'",
                    module.name
                )));
            }
            if !value.is_finite() {
                return Err(invalid(format!(
                    "instance '{instance_name}' sets parameter '{name}' to a non-finite value {value}"
                )));
            }
        }
        self.push(Element::VerilogA {
            name: instance_name.to_string(),
            terminals: mapping,
            parameters: parameters.clone(),
            module: module.clone(),
        });
        Ok(self)
    }

    fn push(&mut self, element: Element) -> &mut Self {
        self.elements.push(element);
        self
    }

    fn branch_count(&self) -> usize {
        self.elements.iter().filter(|e| e.is_branch()).count()
    }

    fn branch_index(&self, element_index: usize) -> Option<usize> {
        let mut branch = 0;
        for (index, element) in self.elements.iter().enumerate() {
            if element.is_branch() {
                if index == element_index {
                    return Some(branch);
                }
                branch += 1;
            }
        }
        None
    }

    fn unknowns(&self) -> usize {
        self.node_names.len() - 1 + self.branch_count()
    }

    /// Solves the DC operating point with Newton iteration.
    ///
    /// A direct solve is attempted first. If it fails (typical for CMOS flip
    /// points), gmin stepping then source stepping are tried, each seeded by
    /// the previous attempt; see [`Circuit::operating_point_with_accuracy`].
    pub fn operating_point(&self) -> Result<Solution, SimError> {
        self.operating_point_with_accuracy(AccuracyMode::default())
            .map(|point| point.solution)
            .map_err(|failure| failure.error)
    }

    /// Solves the DC operating point under `accuracy`.
    ///
    /// Three strategies are tried in order, each seeded by the previous
    /// attempt: a direct Newton solve at the nominal gmin; gmin stepping from a
    /// large shunt down to the nominal one (which pins floating CMOS nodes and
    /// walks a bistable network onto a branch); and source stepping from zero
    /// (which walks the whole circuit from the trivial solution). The returned
    /// [`OperatingPoint`] carries the total iteration count over every attempt.
    ///
    /// A well-posed circuit either converges to a physical solution or the
    /// failure carries the last solver error; a CMOS network never fails with a
    /// bare singular-matrix error just because it is CMOS.
    pub fn operating_point_with_accuracy(
        &self,
        accuracy: AccuracyMode,
    ) -> Result<OperatingPoint, OperatingPointFailure> {
        let (x, iterations) = self.robust_dc(vec![0.0; self.unknowns()], accuracy)?;
        Ok(OperatingPoint {
            solution: self.solution(x),
            iterations,
        })
    }

    /// One robust DC solve from `initial`, shared by the operating point and
    /// every DC sweep point.
    ///
    /// Tries a direct Newton solve, then gmin stepping, then source stepping,
    /// and returns the internal unknown vector with the total iteration count.
    fn robust_dc(
        &self,
        initial: Vec<f64>,
        accuracy: AccuracyMode,
    ) -> Result<(Vec<f64>, usize), OperatingPointFailure> {
        let mut iterations = 0;
        // 1. Direct Newton at the nominal gmin.
        let direct =
            self.newton_with_accuracy(initial.clone(), None, 1.0, GMIN, accuracy, None, |_, _| {
                Ok(())
            });
        iterations += direct.iterations;
        if let Ok(solution) = direct.solution {
            return Ok((solution.x(), iterations));
        }
        // 2. Gmin stepping: start with a shunt large enough to pin every node,
        //    then reduce it by decades, each accepted solution seeding the next.
        let mut x = initial.clone();
        let mut gmin = GMIN_START;
        let mut stepped = false;
        while gmin > GMIN {
            let attempt = self.newton_with_accuracy(
                x.clone(),
                None,
                1.0,
                gmin,
                accuracy,
                None,
                |_, _| Ok(()),
            );
            iterations += attempt.iterations;
            match attempt.solution {
                Ok(solution) => {
                    x = solution.x();
                    stepped = true;
                }
                Err(_) => break,
            }
            gmin /= 10.0;
        }
        if stepped {
            // Finish at the nominal gmin so the extra shunt does not bias the
            // reported solution.
            let attempt = self.newton_with_accuracy(
                x.clone(),
                None,
                1.0,
                GMIN,
                accuracy,
                None,
                |_, _| Ok(()),
            );
            iterations += attempt.iterations;
            if let Ok(solution) = attempt.solution {
                return Ok((solution.x(), iterations));
            }
        }
        // 3. Source stepping from zero, the last fallback.
        let mut x = initial;
        for step in 1..=20 {
            let scale = step as f64 / 20.0;
            let attempt =
                self.newton_with_accuracy(x, None, scale, GMIN, accuracy, None, |_, _| Ok(()));
            iterations += attempt.iterations;
            match attempt.solution {
                Ok(solution) => x = solution.x(),
                Err(error) => return Err(OperatingPointFailure { error, iterations }),
            }
        }
        Ok((x, iterations))
    }

    /// Sweeps one independent source's DC value and returns each operating point.
    pub fn dc_sweep(
        &self,
        source: &str,
        start: f64,
        stop: f64,
        step: f64,
    ) -> Result<Vec<(f64, Solution)>, SimError> {
        self.dc_sweep_with_accuracy(source, start, stop, step, AccuracyMode::default())
            .map(|(points, _)| points)
    }

    /// [`Circuit::dc_sweep`] under `accuracy`, also returning the total Newton
    /// iterations across every sweep point.
    pub fn dc_sweep_with_accuracy(
        &self,
        source: &str,
        start: f64,
        stop: f64,
        step: f64,
        accuracy: AccuracyMode,
    ) -> Result<(Vec<(f64, Solution)>, usize), SimError> {
        if step == 0.0 || (stop - start) / step < 0.0 {
            return Err(invalid("DC sweep step must progress from start to stop"));
        }
        let mut results = Vec::new();
        let mut guess = vec![0.0; self.unknowns()];
        let mut value = start;
        let mut points = 0usize;
        let mut iterations = 0usize;
        loop {
            let scaled = value;
            let circuit = self.with_source_value(source, scaled)?;
            let (x, spent) = circuit
                .robust_dc(guess.clone(), accuracy)
                .map_err(|failure| failure.error)?;
            iterations += spent;
            guess = x.clone();
            results.push((scaled, circuit.solution(x)));
            points += 1;
            if points > 10_000 {
                return Err(invalid("DC sweep exceeded the safety iteration limit"));
            }
            if (step > 0.0 && value >= stop) || (step < 0.0 && value <= stop) {
                break;
            }
            value += step;
            if (step > 0.0 && value > stop) || (step < 0.0 && value < stop) {
                value = stop;
            }
        }
        Ok((results, iterations))
    }

    /// Per-node Kirchhoff current-law residual of `solution`, in amperes.
    ///
    /// The entry for each node is the MNA row residual `A x - b` at the
    /// solution: every element current (including the branch currents of ideal
    /// voltage sources and inductors) plus the gmin shunts. Index 0 is ground
    /// and is always zero. A converged solution has residuals at the Newton
    /// tolerance; a larger value means the solution does not satisfy KCL.
    pub fn kcl_residual(&self, solution: &Solution) -> Result<Vec<f64>, SimError> {
        let x = solution.x();
        if x.len() != self.unknowns() {
            return Err(invalid("solution has the wrong size"));
        }
        let mut system = RealSystem::new(self.unknowns(), self.node_names.len());
        self.stamp_linear(&mut system, None, 1.0);
        self.stamp_nonlinear(&mut system, &x, None, None, None)?;
        for node in 1..self.node_names.len() {
            system.add_g(node, 0, GMIN);
        }
        let mut residual = Vec::with_capacity(self.node_names.len());
        residual.push(0.0);
        for node in 0..self.node_names.len() - 1 {
            let mut sum = -system.rhs[node];
            for (column, value) in x.iter().enumerate() {
                sum += system.matrix.get(node, column) * value;
            }
            residual.push(sum);
        }
        Ok(residual)
    }

    fn with_source_value(&self, source: &str, value: f64) -> Result<Circuit, SimError> {
        let mut circuit = self.clone();
        let mut found = false;
        for element in &mut circuit.elements {
            match element {
                Element::VoltageSource { name, dc, .. } if name == source => {
                    *dc = value;
                    found = true;
                }
                Element::CurrentSource { name, dc, .. } if name == source => {
                    *dc = value;
                    found = true;
                }
                _ => {}
            }
        }
        if !found {
            return Err(invalid(format!("unknown independent source '{source}'")));
        }
        Ok(circuit)
    }

    /// Small-signal AC analysis at `frequency` (Hz), linearised at the operating point.
    pub fn ac(&self, frequency: f64) -> Result<AcSolution, SimError> {
        if !frequency.is_finite() || frequency <= 0.0 {
            return Err(invalid("AC frequency must be positive"));
        }
        let operating_point = self.operating_point()?;
        self.ac_at(frequency, &operating_point)
    }

    /// AC solve at `frequency` for an already-computed operating point.
    fn ac_at(&self, frequency: f64, operating_point: &Solution) -> Result<AcSolution, SimError> {
        if !frequency.is_finite() || frequency <= 0.0 {
            return Err(invalid("AC frequency must be positive"));
        }
        let matrix = self.complex_matrix(frequency, operating_point)?;
        let rhs = self.ac_rhs();
        let x = solve_complex(&matrix, &rhs)?;
        let mut node_voltages = BTreeMap::new();
        node_voltages.insert("0".to_string(), Complex::ZERO);
        for (index, name) in self.node_names.iter().enumerate().skip(1) {
            node_voltages.insert(name.clone(), x[index - 1]);
        }
        Ok(AcSolution {
            frequency,
            node_voltages,
        })
    }

    /// Complex MNA matrix at `frequency` (Hz), linearised at `operating_point`.
    ///
    /// Independent sources are stamped with their branch topology but no
    /// excitation, so the same matrix serves every right-hand side of an AC or
    /// noise analysis. A Verilog-A instance contributes its small-signal
    /// Jacobian conductances at the operating point.
    fn complex_matrix(
        &self,
        frequency: f64,
        operating_point: &Solution,
    ) -> Result<Matrix<Complex>, SimError> {
        let omega = 2.0 * std::f64::consts::PI * frequency;
        let size = self.unknowns();
        let nodes = self.node_names.len();
        let mut matrix: Matrix<Complex> = Matrix::zeros(size);

        for (index, element) in self.elements.iter().enumerate() {
            match element {
                Element::Resistor {
                    a, b, resistance, ..
                } => {
                    complex_g(&mut matrix, *a, *b, nodes, Complex::real(1.0 / resistance));
                }
                Element::Capacitor {
                    a, b, capacitance, ..
                } => {
                    complex_g(
                        &mut matrix,
                        *a,
                        *b,
                        nodes,
                        Complex::new(0.0, omega * capacitance),
                    );
                }
                Element::Inductor {
                    a, b, inductance, ..
                } => {
                    let branch_index = self.branch_index(index).expect("inductor is a branch");
                    let row = nodes - 1 + branch_index;
                    complex_branch(&mut matrix, nodes, *a, *b, row);
                    matrix.set(row, row, Complex::new(0.0, -omega * inductance));
                }
                Element::VoltageSource {
                    positive, negative, ..
                } => {
                    let branch_index = self.branch_index(index).expect("source is a branch");
                    let row = nodes - 1 + branch_index;
                    complex_branch(&mut matrix, nodes, *positive, *negative, row);
                }
                Element::CurrentSource { .. } => {}
                Element::Diode {
                    name,
                    anode,
                    cathode,
                    model,
                } => {
                    validate_diode_card(name, model)?;
                    let v =
                        operating_point.voltage_at(*anode) - operating_point.voltage_at(*cathode);
                    let temperature_k = self.effective_temperature_k();
                    let (_, g) = diode_current_at_temperature(v, model, temperature_k);
                    // Unlike the Level-1 gate charge (conductive-only in
                    // AC, see the Mosfet arm below), the diode charge is
                    // a two-terminal charge `Q(Vd)` with
                    // `Q_anode + Q_cathode = 0`, so its small-signal
                    // susceptance `jw * dQ/dVd` at the operating point
                    // is a physical (reciprocal) stamp. Charge-free
                    // cards (the default) remain conductive-only,
                    // bit-identical.
                    let value = if model.has_charges() {
                        let (_, capacitance) = diode_charge_at_temperature(v, model, temperature_k);
                        Complex::new(g, omega * capacitance)
                    } else {
                        Complex::real(g)
                    };
                    complex_g(&mut matrix, *anode, *cathode, nodes, value);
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
                    let voltages = (
                        operating_point.voltage_at(*drain),
                        operating_point.voltage_at(*gate),
                        operating_point.voltage_at(*source),
                        operating_point.voltage_at(*bulk),
                    );
                    let point = mosfet_operating_point_at_temperature(
                        voltages.0,
                        voltages.1,
                        voltages.2,
                        voltages.3,
                        *width,
                        *length,
                        model,
                        self.effective_temperature_k(),
                    );
                    complex_mosfet(
                        &mut matrix,
                        nodes,
                        *drain,
                        *gate,
                        *source,
                        *bulk,
                        point.gm,
                        point.gds,
                        point.gmb,
                    );
                    // Gate/junction charges are transient-only companions
                    // (see `stamp_charge_currents`): the AC matrix stays
                    // conductive-only, like the Verilog-A dynamic branches
                    // below, because the Level-1 saturation charge is
                    // independent of Vds (no DIBL in the charge), which
                    // would give a nonphysical high-frequency asymptote.
                }
                Element::Bsim4Mosfet {
                    drain,
                    gate,
                    source,
                    bulk,
                    card,
                    ..
                } => {
                    // Same linearisation as the Level-1 device, from the
                    // subset card's terminal currents at the operating point.
                    let voltages = (
                        operating_point.voltage_at(*drain),
                        operating_point.voltage_at(*gate),
                        operating_point.voltage_at(*source),
                        operating_point.voltage_at(*bulk),
                    );
                    let card = self.bsim4_card_at_temperature(card);
                    let point = bsim4_operating_point(
                        voltages.0, voltages.1, voltages.2, voltages.3, &card,
                    );
                    complex_mosfet(
                        &mut matrix,
                        nodes,
                        *drain,
                        *gate,
                        *source,
                        *bulk,
                        point.gm,
                        point.gds,
                        point.gmb,
                    );
                    // Terminal charges: transient-only, as for Level-1.
                }
                Element::VerilogA {
                    module,
                    terminals,
                    parameters,
                    ..
                } => {
                    let values: Vec<f64> = terminals
                        .iter()
                        .map(|&node| operating_point.voltage_at(node))
                        .collect();
                    // AC linearizes at the operating point: dynamic branches
                    // are open (the subset has no j omega companion stamp).
                    let options = veriloga::EvalOptions {
                        temperature_k: self.effective_temperature_k(),
                        dynamics: veriloga::DynamicsMode::OperatingPoint,
                        ..veriloga::EvalOptions::default()
                    };
                    let evaluation = verilog_a_evaluation(module, parameters, &values, &options)?;
                    for ((positive, negative), derivatives) in &evaluation.jacobian {
                        let a = terminals[*positive];
                        let b = terminals[*negative];
                        for (terminal, derivative) in derivatives.iter().enumerate() {
                            let column = terminals[terminal];
                            if column == 0 {
                                continue;
                            }
                            let value = Complex::real(*derivative);
                            if a > 0 && a < nodes {
                                matrix.add(a - 1, column - 1, value);
                            }
                            if b > 0 && b < nodes {
                                matrix.add(b - 1, column - 1, -value);
                            }
                        }
                    }
                }
            }
        }
        Ok(matrix)
    }

    /// AC right-hand side from every independent source's stored phasor.
    fn ac_rhs(&self) -> Vec<Complex> {
        let mut rhs = vec![Complex::ZERO; self.unknowns()];
        let nodes = self.node_names.len();
        let mut branch = 0usize;
        for element in &self.elements {
            match element {
                Element::VoltageSource { ac, .. } => {
                    rhs[nodes - 1 + branch] = *ac;
                    branch += 1;
                }
                Element::Inductor { .. } => branch += 1,
                Element::CurrentSource {
                    positive,
                    negative,
                    ac,
                    ..
                } => {
                    if *positive > 0 {
                        rhs[*positive - 1] = rhs[*positive - 1] + *ac;
                    }
                    if *negative > 0 {
                        rhs[*negative - 1] = rhs[*negative - 1] - *ac;
                    }
                }
                _ => {}
            }
        }
        rhs
    }

    /// AC right-hand side with exactly one independent source driven by
    /// `drive` and every other source at zero.
    ///
    /// For a voltage source the drive is volts; for a current source it is
    /// amperes injected into the source's positive node.
    fn driven_rhs(&self, source: &str, drive: Complex) -> Result<Vec<Complex>, SimError> {
        let mut rhs = vec![Complex::ZERO; self.unknowns()];
        let nodes = self.node_names.len();
        let mut branch = 0usize;
        let mut found = false;
        for element in &self.elements {
            match element {
                Element::VoltageSource { name, .. } => {
                    if name == source {
                        rhs[nodes - 1 + branch] = drive;
                        found = true;
                    }
                    branch += 1;
                }
                Element::Inductor { .. } => branch += 1,
                Element::CurrentSource {
                    name,
                    positive,
                    negative,
                    ..
                } if name == source => {
                    if *positive > 0 {
                        rhs[*positive - 1] = rhs[*positive - 1] + drive;
                    }
                    if *negative > 0 {
                        rhs[*negative - 1] = rhs[*negative - 1] - drive;
                    }
                    found = true;
                }
                _ => {}
            }
        }
        if !found {
            return Err(invalid(format!("unknown independent source '{source}'")));
        }
        Ok(rhs)
    }

    /// Backward-Euler transient analysis from the DC operating point.
    ///
    /// The output axis is the fixed grid `0, time_step, 2 * time_step, ...`;
    /// integration steps are shortened internally to land exactly on source
    /// breakpoints (see [`Waveform::breakpoints_until`]) inside an output
    /// interval, so the emitted samples stay on that grid.
    pub fn transient(&self, time_step: f64, stop_time: f64) -> Result<TransientSolution, SimError> {
        self.transient_waveforms(time_step, stop_time)
            .map(|(solution, _)| solution)
    }

    /// [`Circuit::transient`], also returning the Newton iterations spent
    /// across every time step (including continuation retries), so a summary
    /// does not report zero work for a real transient.
    pub fn transient_with_iterations(
        &self,
        time_step: f64,
        stop_time: f64,
    ) -> Result<(TransientSolution, usize), SimError> {
        self.transient_waveforms(time_step, stop_time)
    }

    /// Runs a transient analysis and stores every node waveform as an exact
    /// result set bound to `manifest` (the M2 waveform-storage contract).
    pub fn transient_results(
        &self,
        manifest: icstudio_results::RunManifest,
        time_step: f64,
        stop_time: f64,
    ) -> Result<icstudio_results::ResultSet, SimError> {
        self.transient_waveforms(time_step, stop_time)?
            .0
            .result_set(manifest)
    }

    /// Runs an AC sweep and stores every non-ground node's phasor magnitude as
    /// an exact result set bound to `manifest` (the M2 AC waveform contract).
    ///
    /// Frequencies are spaced logarithmically (SPICE `dec` semantics), so
    /// every point covers the same ratio of the sweep; the first point is
    /// exactly `start_frequency` and the last is exactly `stop_frequency`.
    /// Each signal is named `<node>|mag|` with unit `V`; its axis is the
    /// frequency vector and its values are the magnitudes of the complex node
    /// voltage.
    pub fn ac_results(
        &self,
        manifest: icstudio_results::RunManifest,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
    ) -> Result<icstudio_results::ResultSet, SimError> {
        self.ac_results_with_accuracy(
            manifest,
            start_frequency,
            stop_frequency,
            points,
            AccuracyMode::default(),
        )
        .map(|(results, _)| results)
    }

    /// [`Circuit::ac_results`] under `accuracy`, also returning the
    /// operating-point Newton iterations (solved once and reused for every
    /// frequency).
    pub fn ac_results_with_accuracy(
        &self,
        manifest: icstudio_results::RunManifest,
        start_frequency: f64,
        stop_frequency: f64,
        points: usize,
        accuracy: AccuracyMode,
    ) -> Result<(icstudio_results::ResultSet, usize), SimError> {
        let frequencies = ac_frequencies(start_frequency, stop_frequency, points)?;
        let operating_point = self
            .operating_point_with_accuracy(accuracy)
            .map_err(|failure| failure.error)?;
        let solutions = frequencies
            .iter()
            .map(|frequency| self.ac_at(*frequency, &operating_point.solution))
            .collect::<Result<Vec<_>, _>>()?;
        let signals = self.node_names.iter().enumerate().skip(1).map(|(_, name)| {
            let values = solutions
                .iter()
                .map(|solution| {
                    solution
                        .node_voltages
                        .get(name)
                        .copied()
                        .unwrap_or(Complex::ZERO)
                        .magnitude()
                })
                .collect();
            icstudio_results::Signal {
                name: format!("{name}|mag|"),
                unit: "V".to_string(),
                axis: frequencies.clone(),
                values,
            }
        });
        let results = icstudio_results::ResultSet::new(manifest, signals)
            .map_err(|error| invalid(error.to_string()))?;
        Ok((results, operating_point.iterations))
    }

    fn transient_waveforms(
        &self,
        time_step: f64,
        stop_time: f64,
    ) -> Result<(TransientSolution, usize), SimError> {
        if !time_step.is_finite() || time_step <= 0.0 || !stop_time.is_finite() || stop_time <= 0.0
        {
            return Err(invalid(
                "transient time step and stop time must be positive",
            ));
        }
        // Land exactly on `stop_time` (SPICE `tstop` semantics): `ceil`
        // intervals, the last shortened to `stop - (steps - 1) * step`.
        // A ratio within 1e-9 (relative) of an integer is that integer,
        // so exactly divisible decimal grids keep their historic count
        // despite binary rounding of the ratio.
        let ratio = stop_time / time_step;
        let nearest = ratio.round();
        let steps_f = if nearest >= 1.0 && (ratio - nearest).abs() <= 1e-9 * ratio.max(1.0) {
            nearest
        } else {
            ratio.ceil()
        };
        if !steps_f.is_finite() || steps_f < 1.0 || steps_f > 10_000_000.0 {
            return Err(invalid("transient step count is out of range"));
        }
        let steps = steps_f as usize;
        let x_prev = self.operating_point()?.x();
        // Verilog-A dynamic-operator state at the operating point: ddt starts
        // from the operating-point charge, idt from zero.
        let initial = vec![None; self.elements.len()];
        let committed = self.verilog_a_dynamics(&x_prev, &initial, None)?;
        let mut times = vec![0.0];
        let mut traces: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for name in &self.node_names {
            traces.insert(name.clone(), vec![0.0]);
        }
        // Re-insert the operating point at t = 0.
        for (index, name) in self.node_names.iter().enumerate() {
            traces.get_mut(name).unwrap()[0] = if index == 0 { 0.0 } else { x_prev[index - 1] };
        }

        // Source breakpoints (PWL kinks, pulse edges) inside `(0, stop_time]`,
        // subdivided into the precomputed schedule by
        // `fixed_window_schedule`: integration steps land exactly on the next
        // breakpoint (strictly after the current time, and only when that
        // shortens the step), so no step straddles a kink or an edge, while
        // samples are still emitted exactly at the fixed-step output points
        // (`output_time = step * time_step`, with the final point the exact
        // `stop_time`), on the same axis as a run without breakpoints
        // (behavior-preserving extraction into `integrate_window`).
        let breakpoints = self.source_breakpoints_until(stop_time);
        // Uniform points plus the exact stop endpoint; the schedule
        // derives each interval's own `dt` from consecutive targets, so
        // the shortened final interval integrates with its true size.
        let mut output_times: Vec<f64> = (1..steps).map(|step| step as f64 * time_step).collect();
        output_times.push(stop_time);
        let schedule = fixed_window_schedule(0.0, &output_times, &breakpoints);
        let node_names = &self.node_names;
        let outcome = self.integrate_window(
            &x_prev,
            &committed,
            &schedule,
            // Asymmetry (documented, deliberately not changed this slice):
            // fixed-step transient numerics are pinned byte-identically, so
            // this path passes the default accuracy and its robust step keeps
            // hardcoding that default internally; a caller's accuracy mode
            // does not reach fixed-step solves. PSS threads its caller's
            // accuracy explicitly into its direct inner solves instead.
            AccuracyMode::default(),
            WindowNumerics::LegacyRobust,
            |target, x| {
                times.push(target);
                for (index, name) in node_names.iter().enumerate() {
                    let value = if index == 0 { 0.0 } else { x[index - 1] };
                    traces.get_mut(name).unwrap().push(value);
                }
            },
        )?;
        Ok((TransientSolution { times, traces }, outcome.iterations))
    }

    /// Integrates one precomputed fixed-step window: every step of
    /// `schedule` in order, committing Verilog-A dynamic state after each
    /// accepted step and calling `emit(target, x)` at the steps flagged for
    /// emission (the output points; breakpoint-subdivision steps inside an
    /// output interval are not emitted).
    ///
    /// Shared by the fixed-step transient ([`WindowNumerics::LegacyRobust`],
    /// behavior-preserving: the gmin-ladder robust step, whose internal
    /// accuracy stays the historical default regardless of the `accuracy`
    /// argument) and by the PSS period map
    /// ([`WindowNumerics::Direct`]: one direct Newton solve per step under
    /// `accuracy`, no gmin ladder, so the map is a deterministic function of
    /// its starting point). Returns the final unknown vector, the committed
    /// Verilog-A state, the total Newton iterations, and the branch scales
    /// captured at the final step (empty on the legacy path).
    fn integrate_window<F>(
        &self,
        x_start: &[f64],
        committed_start: &[Option<BTreeMap<veriloga::Position, f64>>],
        schedule: &[WindowStep],
        accuracy: AccuracyMode,
        numerics: WindowNumerics,
        mut emit: F,
    ) -> Result<WindowOutcome, SimError>
    where
        F: FnMut(f64, &[f64]),
    {
        let mut x_prev = x_start.to_vec();
        let mut committed = committed_start.to_vec();
        let mut iterations = 0usize;
        let mut branch_scales: Vec<f64> = Vec::new();
        for step in schedule {
            match numerics {
                WindowNumerics::LegacyRobust => {
                    let t_start = step.target - step.time_step;
                    let (x_next, next_committed, spent) = self.robust_step_with_cutting(
                        &x_prev,
                        &committed,
                        t_start,
                        step.target,
                        step.time_step,
                    )?;
                    iterations += spent;
                    branch_scales = Vec::new();
                    x_prev = x_next;
                    committed = next_committed;
                    if step.emit {
                        emit(step.target, &x_prev);
                    }
                    continue;
                }
                WindowNumerics::Direct => {
                    let (solution, spent, scales) = self.direct_transient_step(
                        &x_prev,
                        &committed,
                        step.target,
                        step.time_step,
                        accuracy,
                    )?;
                    iterations += spent;
                    branch_scales = scales;
                    x_prev = solution.x();
                    committed =
                        self.verilog_a_dynamics(&x_prev, &committed, Some(step.time_step))?;
                    if step.emit {
                        emit(step.target, &x_prev);
                    }
                }
            }
        }
        Ok(WindowOutcome {
            x: x_prev,
            committed,
            iterations,
            branch_scales,
        })
    }

    /// One transient step by a single direct Newton solve under `accuracy`
    /// (no gmin ladder), for the PSS period map. A failure aborts the period
    /// evaluation with a named error carrying the step's target time and
    /// size, because a trajectory-dependent retry would make the shooting
    /// map nonsmooth.
    fn direct_transient_step(
        &self,
        previous: &[f64],
        committed: &[Option<BTreeMap<veriloga::Position, f64>>],
        time: f64,
        time_step: f64,
        accuracy: AccuracyMode,
    ) -> Result<(Solution, usize, Vec<f64>), SimError> {
        let transient = TransientState {
            time_step,
            committed,
            previous,
        };
        let attempt = self.newton_with_accuracy(
            previous.to_vec(),
            Some(time),
            1.0,
            GMIN,
            accuracy,
            Some(&transient),
            |system, iteration| {
                self.stamp_transient_companions(system, previous, time_step, iteration)
            },
        );
        let iterations = attempt.iterations;
        let branch_scales = attempt.branch_scales;
        match attempt.solution {
            Ok(solution) => Ok((solution, iterations, branch_scales)),
            Err(error) => Err(invalid(format!(
                "PSS inner step failed at t = {time:e} s with step h = {time_step:e} s: {error}"
            ))),
        }
    }

    /// One transient step with the same continuation ladder as the DC
    /// operating point: a direct Newton solve, then gmin stepping seeded by
    /// the previous time point. A CMOS network switching through a clock edge
    /// is as hard as a DC flip point, so a bare Newton solve is not enough
    /// (issue #16).
    fn robust_transient_step(
        &self,
        previous: &[f64],
        committed: &[Option<BTreeMap<veriloga::Position, f64>>],
        time: f64,
        time_step: f64,
    ) -> Result<(Solution, usize), SimError> {
        let transient = TransientState {
            time_step,
            committed,
            previous,
        };
        let direct = self.newton_with_accuracy(
            previous.to_vec(),
            Some(time),
            1.0,
            GMIN,
            AccuracyMode::default(),
            Some(&transient),
            |system, iteration| {
                self.stamp_transient_companions(system, previous, time_step, iteration)
            },
        );
        let mut iterations = direct.iterations;
        let mut last_error = match direct.solution {
            Ok(solution) => return Ok((solution, iterations)),
            Err(error) => error,
        };
        // Gmin stepping from a large shunt down to the nominal one, each
        // accepted solution seeding the next.
        let mut x = previous.to_vec();
        let mut gmin = GMIN_START;
        let mut stepped = false;
        while gmin > GMIN {
            let attempt = self.newton_with_accuracy(
                x.clone(),
                Some(time),
                1.0,
                gmin,
                AccuracyMode::default(),
                Some(&transient),
                |system, iteration| {
                    self.stamp_transient_companions(system, previous, time_step, iteration)
                },
            );
            iterations += attempt.iterations;
            match attempt.solution {
                Ok(solution) => {
                    x = solution.x();
                    stepped = true;
                }
                Err(error) => {
                    last_error = error;
                    break;
                }
            }
            gmin /= 10.0;
        }
        if stepped {
            let attempt = self.newton_with_accuracy(
                x,
                Some(time),
                1.0,
                GMIN,
                AccuracyMode::default(),
                Some(&transient),
                |system, iteration| {
                    self.stamp_transient_companions(system, previous, time_step, iteration)
                },
            );
            iterations += attempt.iterations;
            match attempt.solution {
                Ok(solution) => return Ok((solution, iterations)),
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    }

    /// Executes one scheduled transient interval under `LegacyRobust`, cutting
    /// the internal timestep recursively (halving down to a bounded floor)
    /// when `robust_transient_step` fails to converge on a steep switching edge.
    #[allow(clippy::type_complexity)]
    fn robust_step_with_cutting(
        &self,
        x_start: &[f64],
        committed_start: &[Option<BTreeMap<veriloga::Position, f64>>],
        t_start: f64,
        t_target: f64,
        full_step: f64,
    ) -> Result<
        (
            Vec<f64>,
            Vec<Option<BTreeMap<veriloga::Position, f64>>>,
            usize,
        ),
        SimError,
    > {
        match self.robust_transient_step(x_start, committed_start, t_target, full_step) {
            Ok((solution, spent)) => {
                let x_next = solution.x();
                let next_committed =
                    self.verilog_a_dynamics(&x_next, committed_start, Some(full_step))?;
                Ok((x_next, next_committed, spent))
            }
            Err(mut last_error) => {
                let min_substep = (full_step * 1e-5).max(1e-15).min(full_step * 0.25);
                if full_step <= min_substep {
                    return Err(last_error);
                }
                const MAX_CUT_ATTEMPTS: usize = 16_384;
                let mut sub_step = (full_step * 0.5).max(min_substep);
                let mut sub_prev = t_start;
                let mut x_cur = x_start.to_vec();
                let mut committed_cur = committed_start.to_vec();
                let mut total_spent = 0usize;
                let mut attempts = 0usize;
                while sub_prev < t_target {
                    if attempts >= MAX_CUT_ATTEMPTS {
                        return Err(invalid(format!(
                            "transient step cutting exhausted {MAX_CUT_ATTEMPTS} attempts \
                             at t = {sub_prev:e} s: {last_error}"
                        )));
                    }
                    attempts += 1;
                    let remaining = t_target - sub_prev;
                    let (sub_target, h) =
                        if sub_step >= remaining || (remaining - sub_step) <= 1e-6 * sub_step {
                            (t_target, remaining)
                        } else {
                            (sub_prev + sub_step, sub_step)
                        };
                    match self.robust_transient_step(&x_cur, &committed_cur, sub_target, h) {
                        Ok((solution, spent)) => {
                            total_spent += spent;
                            x_cur = solution.x();
                            committed_cur =
                                self.verilog_a_dynamics(&x_cur, &committed_cur, Some(h))?;
                            sub_prev = sub_target;
                            sub_step = (h * 1.5).min(full_step);
                        }
                        Err(error) => {
                            last_error = error;
                            if h <= min_substep {
                                return Err(invalid(format!(
                                    "transient Newton failed after step cutting to {h:e} s \
                                     at t = {sub_prev:e} s: {last_error}"
                                )));
                            }
                            sub_step = (h * 0.5).max(min_substep);
                        }
                    }
                }
                Ok((x_cur, committed_cur, total_spent))
            }
        }
    }

    fn stamp_transient_companions(
        &self,
        system: &mut RealSystem,
        previous: &[f64],
        time_step: f64,
        _iteration: usize,
    ) -> Result<(), SimError> {
        let nodes = self.node_names.len();
        let mut branch = 0usize;
        for element in &self.elements {
            match element {
                Element::Capacitor {
                    a, b, capacitance, ..
                } => {
                    let v_prev =
                        node_voltage(previous, nodes, *a) - node_voltage(previous, nodes, *b);
                    let conductance = capacitance / time_step;
                    let equivalent = conductance * v_prev;
                    system.add_g(*a, *b, conductance);
                    system.add_i(*a, equivalent);
                    system.add_i(*b, -equivalent);
                }
                Element::Inductor {
                    a, b, inductance, ..
                } => {
                    let branch_index = branch;
                    let row = nodes - 1 + branch_index;
                    let i_prev = previous[row];
                    system.voltage_branch(nodes, *a, *b, row, 0.0);
                    let d = -inductance / time_step;
                    system.matrix.add(row, row, d);
                    system.rhs[row] += d * i_prev;
                    branch += 1;
                }
                Element::VoltageSource { .. } => {
                    branch += 1;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Newton iteration over a real MNA system with the default accuracy.
    ///
    /// `extra` stamps iteration-dependent companion models; `initial` is the
    /// starting point.
    fn newton(
        &self,
        initial: Vec<f64>,
        source_time: Option<f64>,
        source_scale: f64,
        transient: Option<&TransientState<'_>>,
        extra: impl Fn(&mut RealSystem, usize) -> Result<(), SimError>,
    ) -> Result<Solution, SimError> {
        self.newton_with_accuracy(
            initial,
            source_time,
            source_scale,
            GMIN,
            AccuracyMode::default(),
            transient,
            extra,
        )
        .solution
    }

    /// Newton iteration over a real MNA system under `accuracy`.
    ///
    /// `extra` stamps iteration-dependent companion models; `initial` is the
    /// starting point and `gmin` the shunt from every node to ground (the
    /// operating-point driver raises it during gmin stepping). Nonlinear
    /// devices are evaluated with fetlim-style voltage limiting relative to the
    /// previous iteration, so a CMOS device turning on is never evaluated at an
    /// unbounded extrapolation. A step is accepted when every unknown meets the
    /// mode's tolerances (node voltages against `vntol`, branch currents
    /// against `abstol`, both plus `reltol * |value|`; for a branch current
    /// `|value|` is the term scale of its terminal KCL rows, as in the
    /// residual check below).
    #[allow(clippy::too_many_arguments)]
    fn newton_with_accuracy(
        &self,
        initial: Vec<f64>,
        source_time: Option<f64>,
        source_scale: f64,
        gmin: f64,
        accuracy: AccuracyMode,
        transient: Option<&TransientState<'_>>,
        extra: impl Fn(&mut RealSystem, usize) -> Result<(), SimError>,
    ) -> NewtonAttempt {
        let settings = accuracy.settings();
        let size = self.unknowns();
        if initial.len() != size {
            return NewtonAttempt {
                solution: Err(invalid("initial solution has the wrong size")),
                iterations: 0,
                branch_scales: Vec::new(),
            };
        }
        let mut x = initial;
        let mut last_evaluated: Option<Vec<f64>> = None;
        let mut verilog_a_history: Vec<Option<Vec<f64>>> = vec![None; self.elements.len()];
        let voltage_unknowns = self.node_names.len() - 1;
        let mut last_worst_node: Option<usize> = None;
        for iteration in 0..settings.max_iterations {
            let mut system = RealSystem::new(size, self.node_names.len());
            self.stamp_linear(&mut system, source_time, source_scale);
            if let Err(error) = self.stamp_nonlinear(
                &mut system,
                &x,
                last_evaluated.as_deref(),
                Some(&mut verilog_a_history),
                transient,
            ) {
                return NewtonAttempt {
                    solution: Err(error),
                    iterations: iteration,
                    branch_scales: Vec::new(),
                };
            }
            if let Err(error) = extra(&mut system, iteration) {
                return NewtonAttempt {
                    solution: Err(error),
                    iterations: iteration,
                    branch_scales: Vec::new(),
                };
            }
            // gmin: a shunt keeps floating nodes solvable, as in SPICE.
            for node in 1..self.node_names.len() {
                system.add_g(node, 0, gmin);
            }
            let next = match solve_with_kind(&system.matrix, &system.rhs, self.solver) {
                Ok(next) => next,
                Err(message) => {
                    let worst_idx = last_worst_node.or_else(|| {
                        (0..voltage_unknowns)
                            .max_by(|&a, &b| system.rhs[a].abs().total_cmp(&system.rhs[b].abs()))
                    });
                    let worst_node = worst_idx.map(|idx| self.node_names[idx + 1].as_str());
                    return NewtonAttempt {
                        solution: Err(SimError(format_newton_failure(
                            &message,
                            source_time,
                            worst_node,
                        ))),
                        iterations: iteration,
                        branch_scales: Vec::new(),
                    };
                }
            };
            // Branch currents are not measured against their own magnitude
            // alone: a voltage-source or inductor current is set by KCL at
            // its terminal nodes, so its scale is the term scale of those
            // node rows (the same scale `residual_converged` applies). In a
            // transient step the charge rows contain cancelling terms of
            // size ~(dQ/dV)/h * V; the branch current they determine cannot
            // be resolved below ~eps times that scale in double precision,
            // however stationary the voltages are, so judging its step
            // against `abstol + reltol * |I|` alone never converges. Node
            // voltages keep the strict per-unknown check.
            let mut branch_scales = vec![0.0f64; size];
            for row in 0..voltage_unknowns {
                let mut row_scale = system.rhs[row].abs();
                for (column, value) in system.matrix.row_entries(row) {
                    row_scale += (value * next[column]).abs();
                }
                for (column, value) in system.matrix.row_entries(row) {
                    if column >= voltage_unknowns && value != 0.0 {
                        branch_scales[column] = branch_scales[column].max(row_scale);
                    }
                }
            }
            let mut converged = true;
            let mut worst_ratio = -1.0f64;
            let mut worst_idx = None;
            for (index, (old, new)) in x.iter().zip(next.iter()).enumerate() {
                let is_voltage = index < voltage_unknowns;
                let delta = (new - old).abs();
                let scale = if is_voltage {
                    *new
                } else {
                    branch_scales[index].max(new.abs())
                };
                if is_voltage {
                    let tol = settings.vntol + settings.reltol * new.abs();
                    let ratio = if delta.is_finite() && tol.is_finite() {
                        delta / tol.max(f64::MIN_POSITIVE)
                    } else {
                        f64::INFINITY
                    };
                    if ratio > worst_ratio || (worst_idx.is_none()) {
                        worst_ratio = ratio;
                        worst_idx = Some(index);
                    }
                }
                if !settings.converged(delta, scale, is_voltage) {
                    converged = false;
                }
            }
            if worst_idx.is_some() {
                last_worst_node = worst_idx;
            }
            // A small step is not enough: the limited device evaluation can
            // make a runaway iterate look stationary, so the true residual at
            // the new point must also satisfy the tolerance.
            if converged {
                converged = self.residual_converged(
                    &next,
                    source_time,
                    source_scale,
                    gmin,
                    &settings,
                    transient,
                    &extra,
                    iteration,
                );
            }
            last_evaluated = Some(x);
            x = next;
            if converged {
                return NewtonAttempt {
                    solution: Ok(self.solution(x)),
                    iterations: iteration + 1,
                    branch_scales,
                };
            }
        }
        let worst_node = last_worst_node.map(|idx| self.node_names[idx + 1].as_str());
        let base = format!(
            "Newton iteration did not converge under {} accuracy after {} iterations",
            accuracy.name(),
            settings.max_iterations
        );
        NewtonAttempt {
            solution: Err(invalid(format_newton_failure(
                &base,
                source_time,
                worst_node,
            ))),
            iterations: settings.max_iterations,
            branch_scales: Vec::new(),
        }
    }

    fn solution(&self, x: Vec<f64>) -> Solution {
        let nodes = self.node_names.len();
        let mut node_voltages = Vec::with_capacity(nodes);
        node_voltages.push(0.0);
        node_voltages.extend_from_slice(&x[..nodes - 1]);
        let mut branch_currents = Vec::new();
        branch_currents.extend_from_slice(&x[nodes - 1..]);
        Solution {
            node_names: self.node_names.clone(),
            node_voltages,
            branch_currents,
        }
    }

    fn stamp_linear(&self, system: &mut RealSystem, source_time: Option<f64>, source_scale: f64) {
        let nodes = self.node_names.len();
        let mut branch = 0usize;
        for element in &self.elements {
            match element {
                Element::Resistor {
                    a, b, resistance, ..
                } => {
                    system.add_g(*a, *b, 1.0 / resistance);
                }
                Element::Capacitor { .. } => {}
                Element::Inductor { a, b, .. } => {
                    let row = nodes - 1 + branch;
                    // In transient analysis the companion model replaces the DC short.
                    if source_time.is_none() {
                        system.voltage_branch(nodes, *a, *b, row, 0.0);
                    }
                    branch += 1;
                }
                Element::VoltageSource {
                    positive,
                    negative,
                    dc,
                    waveform,
                    ..
                } => {
                    let row = nodes - 1 + branch;
                    let value = match (source_time, waveform) {
                        (Some(time), Some(waveform)) => waveform.value(time),
                        _ => *dc,
                    };
                    system.voltage_branch(nodes, *positive, *negative, row, value * source_scale);
                    branch += 1;
                }
                Element::CurrentSource {
                    positive,
                    negative,
                    dc,
                    waveform,
                    ..
                } => {
                    let value = match (source_time, waveform) {
                        (Some(time), Some(waveform)) => waveform.value(time),
                        _ => *dc,
                    } * source_scale;
                    system.add_i(*positive, value);
                    system.add_i(*negative, -value);
                }
                Element::Diode { .. }
                | Element::Mosfet { .. }
                | Element::Bsim4Mosfet { .. }
                | Element::VerilogA { .. } => {}
            }
        }
    }

    /// Whether every MNA row residual of `x` meets the Newton tolerance.
    ///
    /// The residual is computed with the unlimited device models (the physical
    /// evaluation), and each row is compared against the magnitude of the
    /// terms that cancel to produce it: `|r| <= tol + reltol * scale`. A node
    /// row is a current residual and a branch row a voltage residual, so the
    /// same absolute floors as the step check apply.
    #[allow(clippy::too_many_arguments)]
    fn residual_converged(
        &self,
        x: &[f64],
        source_time: Option<f64>,
        source_scale: f64,
        gmin: f64,
        settings: &AccuracySettings,
        transient: Option<&TransientState<'_>>,
        extra: &impl Fn(&mut RealSystem, usize) -> Result<(), SimError>,
        iteration: usize,
    ) -> bool {
        let mut system = RealSystem::new(self.unknowns(), self.node_names.len());
        self.stamp_linear(&mut system, source_time, source_scale);
        if self
            .stamp_nonlinear(&mut system, x, None, None, transient)
            .is_err()
        {
            return false;
        }
        if extra(&mut system, iteration).is_err() {
            return false;
        }
        for node in 1..self.node_names.len() {
            system.add_g(node, 0, gmin);
        }
        for row in 0..x.len() {
            let mut sum = -system.rhs[row];
            let mut scale = system.rhs[row].abs();
            // Only stored entries contribute; a missing entry is exactly zero.
            for (column, value) in system.matrix.row_entries(row) {
                let term = value * x[column];
                sum += term;
                scale += term.abs();
            }
            let branch_row = row >= self.node_names.len() - 1;
            if !settings.converged(sum.abs(), scale, branch_row) {
                return false;
            }
        }
        true
    }

    /// Stamps the nonlinear devices at `x`.
    ///
    /// When `previous` is the last evaluated iterate, MOSFET terminal voltages
    /// are first passed through [`fetlim`], the standard SPICE per-iteration
    /// clamp on gate-source and drain-source changes, and a diode junction
    /// voltage is passed through [`pnjlim`] (see [`limited_diode_voltage`]),
    /// the standard SPICE junction-voltage limiter. The device and its
    /// derivatives are then evaluated consistently at the limited bias; the
    /// Newton state itself is not clamped by either limiter.
    ///
    /// Verilog-A instances are limited the same way: `verilog_a_history`
    /// tracks the last evaluation point per element, and each terminal voltage
    /// may move at most [`VERILOG_A_MAX_STEP`] from it, so a stiff exponential
    /// is never evaluated far beyond its accepted point. Passing `None` (the
    /// residual and KCL checks) evaluates unlimited at `x`.
    fn stamp_nonlinear(
        &self,
        system: &mut RealSystem,
        x: &[f64],
        previous: Option<&[f64]>,
        verilog_a_history: Option<&mut [Option<Vec<f64>>]>,
        transient: Option<&TransientState<'_>>,
    ) -> Result<(), SimError> {
        let nodes = self.node_names.len();
        let terminal_voltages =
            |values: &[f64], drain: usize, gate: usize, source: usize, bulk: usize| {
                (
                    node_voltage(values, nodes, drain),
                    node_voltage(values, nodes, gate),
                    node_voltage(values, nodes, source),
                    node_voltage(values, nodes, bulk),
                )
            };
        let mut verilog_a_history = verilog_a_history;
        for (element_index, element) in self.elements.iter().enumerate() {
            match element {
                Element::Diode {
                    name,
                    anode,
                    cathode,
                    model,
                } => {
                    // Solve-entry card guard: a hand-built card reaches
                    // `Circuit::diode` unchecked (the builder is
                    // infallible), so validate here, where the card first
                    // enters stamp computation, before the limiter or the
                    // evaluator can turn a non-positive emission/saturation
                    // current into a NaN critical voltage and a clamp panic.
                    validate_diode_card(name, model)?;
                    let v_raw = node_voltage(x, nodes, *anode) - node_voltage(x, nodes, *cathode);
                    // pnjlim-style limiting against the last evaluated
                    // iterate, mirroring fetlim's state threading above:
                    // with no previous iterate (the first Newton pass and
                    // the unlimited residual/KCL checks) the junction is
                    // evaluated as-is. The companion below is built at the
                    // limited voltage.
                    let v = match previous {
                        Some(old) => limited_diode_voltage(
                            v_raw,
                            node_voltage(old, nodes, *anode) - node_voltage(old, nodes, *cathode),
                            model,
                            self.effective_temperature_k(),
                        ),
                        None => v_raw,
                    };
                    let (current, conductance) =
                        diode_current_at_temperature(v, model, self.effective_temperature_k());
                    let equivalent = current - conductance * v;
                    system.add_g(*anode, *cathode, conductance);
                    system.add_i(*anode, -equivalent);
                    system.add_i(*cathode, equivalent);
                    // Junction/diffusion displacement currents, backward
                    // Euler from the previous accepted point, exactly as
                    // the MOSFET charge stamps below: charges evaluated
                    // at the same pnjlim-limited terminal voltage as the
                    // conduction current (internal limiting when RS > 0),
                    // open outside transient analysis. A charge-free
                    // card (the default) stamps nothing.
                    if let Some(state) = transient
                        && model.has_charges()
                    {
                        let previous_v = node_voltage(state.previous, nodes, *anode)
                            - node_voltage(state.previous, nodes, *cathode);
                        let temperature_k = self.effective_temperature_k();
                        let (charge_now, capacitance) =
                            diode_charge_at_temperature(v, model, temperature_k);
                        let (charge_previous, _) =
                            diode_charge_at_temperature(previous_v, model, temperature_k);
                        stamp_diode_charges(
                            system,
                            *anode,
                            *cathode,
                            v,
                            charge_now,
                            capacitance,
                            charge_previous,
                            state.time_step,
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
                    let voltages = limited_mosfet_voltages(
                        terminal_voltages(x, *drain, *gate, *source, *bulk),
                        previous.map(|old| terminal_voltages(old, *drain, *gate, *source, *bulk)),
                    );
                    let point = mosfet_operating_point_at_temperature(
                        voltages.0,
                        voltages.1,
                        voltages.2,
                        voltages.3,
                        *width,
                        *length,
                        model,
                        self.effective_temperature_k(),
                    );
                    stamp_mosfet(
                        system, nodes, *drain, *gate, *source, *bulk, &point, voltages,
                    );
                    // Gate/junction displacement currents, backward Euler
                    // from the previous accepted point. Absent outside
                    // transient analysis, so the charges are open at DC.
                    if let Some(state) = transient
                        && model.has_capacitances()
                    {
                        let previous =
                            terminal_voltages(state.previous, *drain, *gate, *source, *bulk);
                        stamp_level1_charges(
                            system,
                            nodes,
                            [*drain, *gate, *source, *bulk],
                            voltages,
                            previous,
                            *width,
                            *length,
                            model,
                            state.time_step,
                            self.effective_temperature_k(),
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
                    let voltages = limited_mosfet_voltages(
                        terminal_voltages(x, *drain, *gate, *source, *bulk),
                        previous.map(|old| terminal_voltages(old, *drain, *gate, *source, *bulk)),
                    );
                    let card = self.bsim4_card_at_temperature(card);
                    let point = bsim4_operating_point(
                        voltages.0, voltages.1, voltages.2, voltages.3, &card,
                    );
                    // The subset card already handles reverse mode
                    // internally (drain/source swap for forward Vds < 0)
                    // and the PMOS polarity mirror internally (mirrored
                    // biases, negated current, derivatives physical), so
                    // its derivatives are stamped directly; Level-1 instead
                    // transforms them in `primitive_with_swap` and in
                    // `mosfet_operating_point_at_temperature`, but both
                    // reach the same generic current-plus-conductance stamp.
                    stamp_mosfet(
                        system, nodes, *drain, *gate, *source, *bulk, &point, voltages,
                    );
                    // Same Level-1-style terminal charges from the
                    // subset's Cox/threshold (see
                    // `Bsim4Subset::terminal_charges`); open at DC.
                    if let Some(state) = transient {
                        let previous =
                            terminal_voltages(state.previous, *drain, *gate, *source, *bulk);
                        stamp_bsim4_charges(
                            system,
                            nodes,
                            [*drain, *gate, *source, *bulk],
                            voltages,
                            previous,
                            &card,
                            state.time_step,
                        );
                    }
                }
                Element::VerilogA {
                    module,
                    terminals,
                    parameters,
                    ..
                } => {
                    let mut values: Vec<f64> = terminals
                        .iter()
                        .map(|&node| node_voltage(x, nodes, node))
                        .collect();
                    if let Some(history) = verilog_a_history.as_deref_mut() {
                        let slot = &mut history[element_index];
                        if let Some(previous_values) = slot.as_deref() {
                            for (value, previous_value) in
                                values.iter_mut().zip(previous_values.iter())
                            {
                                *value = *previous_value
                                    + (*value - *previous_value)
                                        .clamp(-VERILOG_A_MAX_STEP, VERILOG_A_MAX_STEP);
                            }
                        }
                        *slot = Some(values.clone());
                    }
                    let empty = BTreeMap::new();
                    let options = verilog_a_options(
                        transient,
                        element_index,
                        &empty,
                        self.effective_temperature_k(),
                    );
                    let evaluation = verilog_a_evaluation(module, parameters, &values, &options)?;
                    for ((positive, negative), current) in &evaluation.currents {
                        let a = terminals[*positive];
                        let b = terminals[*negative];
                        let derivatives = evaluation
                            .jacobian
                            .get(&(*positive, *negative))
                            .ok_or_else(|| {
                                invalid(format!(
                                    "Verilog-A module '{}' has no Jacobian row for branch ({positive},{negative})",
                                    module.name
                                ))
                            })?;
                        let mut equivalent = *current;
                        for (terminal, derivative) in derivatives.iter().enumerate() {
                            equivalent -= derivative * values[terminal];
                        }
                        for (terminal, derivative) in derivatives.iter().enumerate() {
                            let column = terminals[terminal];
                            if column == 0 {
                                continue;
                            }
                            if a > 0 && a < nodes {
                                system.matrix.add(a - 1, column - 1, *derivative);
                            }
                            if b > 0 && b < nodes {
                                system.matrix.add(b - 1, column - 1, -derivative);
                            }
                        }
                        system.add_i(a, -equivalent);
                        system.add_i(b, equivalent);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Dynamic-operator state of every Verilog-A element at the solution `x`.
    ///
    /// With `time_step = None` this is the operating-point state: the charge
    /// of every `ddt` operand and a zero integral for `idt`. With a step size
    /// it is the backward-Euler state at `x`: the operand for `ddt` and
    /// `previous + h X` for `idt`. Committing the result at an accepted point
    /// is the state for the next step.
    fn verilog_a_dynamics(
        &self,
        x: &[f64],
        committed: &[Option<BTreeMap<veriloga::Position, f64>>],
        time_step: Option<f64>,
    ) -> Result<Vec<Option<BTreeMap<veriloga::Position, f64>>>, SimError> {
        let nodes = self.node_names.len();
        let mut next = committed.to_vec();
        let empty = BTreeMap::new();
        for (index, element) in self.elements.iter().enumerate() {
            let Element::VerilogA {
                module,
                terminals,
                parameters,
                ..
            } = element
            else {
                continue;
            };
            let values: Vec<f64> = terminals
                .iter()
                .map(|&node| node_voltage(x, nodes, node))
                .collect();
            let previous = committed[index].as_ref().unwrap_or(&empty);
            let dynamics = match time_step {
                Some(time_step) => veriloga::DynamicsMode::Transient {
                    time_step,
                    previous,
                },
                None => veriloga::DynamicsMode::OperatingPoint,
            };
            let options = veriloga::EvalOptions {
                temperature_k: self.effective_temperature_k(),
                initial_step: time_step.is_none(),
                dynamics,
            };
            let evaluation = verilog_a_evaluation(module, parameters, &values, &options)?;
            next[index] = Some(evaluation.dynamics);
        }
        Ok(next)
    }
}

/// Evaluates one Verilog-A instance at the given per-terminal voltages.
fn verilog_a_evaluation(
    module: &veriloga::Module,
    parameters: &BTreeMap<String, f64>,
    values: &[f64],
    options: &veriloga::EvalOptions<'_>,
) -> Result<veriloga::Evaluation, SimError> {
    let node_voltages: BTreeMap<String, f64> = module
        .terminals
        .iter()
        .cloned()
        .zip(values.iter().copied())
        .collect();
    module
        .evaluate_with_jacobian_and_options(&node_voltages, parameters, options)
        .map_err(|error| SimError(format!("Verilog-A module '{}': {error}", module.name)))
}

/// Dynamic state of one transient step: the backward-Euler step size, the
/// Verilog-A operator values committed at the previous accepted point, and
/// that point's unknown vector (`previous`).
///
/// Without this context an evaluation is an operating-point one: dynamic
/// branches are open and `@(initial_step)` runs. Charge-based device
/// companions (MOSFET terminal charges) take their backward-Euler history
/// charge from `previous`, since a terminal charge is a pure function of
/// the terminal voltages at the previous accepted point.
struct TransientState<'a> {
    time_step: f64,
    committed: &'a [Option<BTreeMap<veriloga::Position, f64>>],
    previous: &'a [f64],
}

/// Evaluation options for one Verilog-A element of a circuit, at the
/// circuit's effective temperature (`temperature_k`, kelvin).
fn verilog_a_options<'a>(
    transient: Option<&'a TransientState<'_>>,
    element_index: usize,
    empty: &'a BTreeMap<veriloga::Position, f64>,
    temperature_k: f64,
) -> veriloga::EvalOptions<'a> {
    match transient {
        Some(state) => veriloga::EvalOptions {
            temperature_k,
            initial_step: false,
            dynamics: veriloga::DynamicsMode::Transient {
                time_step: state.time_step,
                previous: state.committed[element_index].as_ref().unwrap_or(empty),
            },
        },
        None => veriloga::EvalOptions {
            temperature_k,
            initial_step: true,
            dynamics: veriloga::DynamicsMode::OperatingPoint,
        },
    }
}

/// Frequencies of a logarithmic AC sweep, always including both endpoints
/// exactly. A single point is the start frequency; equal endpoints repeat it.
fn ac_frequencies(start: f64, stop: f64, points: usize) -> Result<Vec<f64>, SimError> {
    if points == 0 {
        return Err(invalid("AC sweep needs at least one point"));
    }
    if !start.is_finite() || !stop.is_finite() || start <= 0.0 || stop < start {
        return Err(invalid(
            "AC sweep needs finite frequencies with 0 < start <= stop",
        ));
    }
    if points == 1 {
        return Ok(vec![start]);
    }
    let ratio = stop / start;
    let mut frequencies = Vec::with_capacity(points);
    for index in 0..points {
        let frequency = if index == 0 {
            start
        } else if index == points - 1 {
            stop
        } else {
            start * ratio.powf(index as f64 / (points - 1) as f64)
        };
        frequencies.push(frequency);
    }
    Ok(frequencies)
}

fn node_voltage(x: &[f64], nodes: usize, node: usize) -> f64 {
    if node == 0 || node >= nodes {
        0.0
    } else {
        x[node - 1]
    }
}

/// fetlim-style MOSFET voltage limiting.
///
/// Given this iteration's and the previous iteration's gate-source and
/// drain-source voltages, returns bounded evaluation values: each may move at
/// most [`FETLIM_MAX_STEP`] volts per Newton iteration. Standard SPICE limits
/// the per-iteration MOSFET bias change this way so the square law (or the
/// BSIM4 exponential) is never evaluated at an unbounded extrapolation.
fn fetlim(vgs: f64, vgs_old: f64, vds: f64, vds_old: f64) -> (f64, f64) {
    let vgs = vgs_old + (vgs - vgs_old).clamp(-FETLIM_MAX_STEP, FETLIM_MAX_STEP);
    let vds = vds_old + (vds - vds_old).clamp(-FETLIM_MAX_STEP, FETLIM_MAX_STEP);
    (vgs, vds)
}

/// Applies [`fetlim`] to a MOSFET's terminal voltages.
///
/// The source and bulk stay fixed; the gate and drain are reconstructed from
/// the limited gate-source and drain-source voltages.
fn limited_mosfet_voltages(
    (drain, gate, source, bulk): (f64, f64, f64, f64),
    previous: Option<(f64, f64, f64, f64)>,
) -> (f64, f64, f64, f64) {
    let Some((old_drain, old_gate, old_source, _)) = previous else {
        return (drain, gate, source, bulk);
    };
    let (vgs, vds) = fetlim(
        gate - source,
        old_gate - old_source,
        drain - source,
        old_drain - old_source,
    );
    (source + vds, source + vgs, source, bulk)
}

/// Critical diode junction voltage `vt * ln(vt / (sqrt(2) * Is))`.
///
/// This is the one computation of the evaluator's exponential cap in
/// [`diode_current_at_temperature`]; the limiter below uses the identical
/// value (same `vt`, same temperature-adjusted saturation current), never
/// a second constant.
fn diode_critical_voltage(vt: f64, saturation_current: f64) -> f64 {
    vt * (vt / (2.0_f64.sqrt() * saturation_current)).ln()
}

/// pnjlim-style diode junction-voltage limiting (the standard SPICE
/// textbook algorithm, implemented here from that public description).
///
/// Given this iteration's junction voltage `vnew`, the previous
/// evaluated iterate's `vold`, the emission-scaled thermal voltage
/// `vt = N * Vt` and the critical voltage `vcrit` (see
/// [`diode_critical_voltage`]), returns the voltage the diode evaluator
/// may see this iteration:
///
/// - Forward excursion beyond the cap: when `vnew > vcrit` and the step
///   is not small (`|vnew - vold| > 2 * vt`):
///   - if `vold > 0`, the step is damped logarithmically,
///     `vlim = vold + vt * ln(1 + (vnew - vold) / vt)`, when the argument
///     is positive; otherwise (the iterate fell far back toward `vcrit`
///     from a much larger `vold`) `vlim = vcrit`;
///   - if `vold <= 0`, `vlim = vt * ln(vnew / vt)` (the `vnew <= 0`
///     guard returns `vcrit`, reachable only for a non-positive `vcrit`,
///     where the logarithm would be undefined).
/// - Negative-side linear limiting: when `vnew <= vcrit`, both voltages
///   are negative and the step is not small, `vlim = (vold + vnew) / 2`
///   (a slope factor of one half), damping a reverse excursion the same
///   linear way fetlim damps a MOSFET bias step.
/// - Otherwise (below `vcrit` on the positive side, or a small step
///   `|vnew - vold| <= 2 * vt` anywhere) `vlim = vnew` unchanged, so
///   near a solution the iteration is exact Newton.
///
/// A non-positive `vt` (a degenerate, directly constructed model card)
/// passes `vnew` through unchanged rather than dividing by zero; the
/// evaluator's own behaviour for such a card is unchanged.
fn pnjlim(vnew: f64, vold: f64, vt: f64, vcrit: f64) -> f64 {
    if vt <= 0.0 {
        return vnew;
    }
    if vnew > vcrit && (vnew - vold).abs() > 2.0 * vt {
        if vold > 0.0 {
            let arg = 1.0 + (vnew - vold) / vt;
            if arg > 0.0 {
                vold + vt * arg.ln()
            } else {
                vcrit
            }
        } else if vnew > 0.0 {
            vt * (vnew / vt).ln()
        } else {
            vcrit
        }
    } else if vnew < 0.0 && vold < 0.0 && (vnew - vold).abs() > 2.0 * vt {
        (vold + vnew) / 2.0
    } else {
        vnew
    }
}

/// Applies [`pnjlim`] to a diode junction voltage for one Newton
/// iteration, with `vt` and `vcrit` derived from `model` at
/// `temperature_k` exactly as [`diode_current_at_temperature`] derives
/// them (emission-scaled thermal voltage; temperature-adjusted
/// saturation current through the card's `xti` law).
///
/// With series resistance the limiter wraps the *internal* junction
/// voltage: both terminal iterates are mapped to their internal
/// voltages (see [`diode_internal_voltage`]), [`pnjlim`] limits the
/// internal step, and the result is mapped back to the terminal
/// voltage `Vj_lim + RS * Id_junction(Vj_lim)` that realises it, so
/// the stamp companion built at the returned voltage evaluates the
/// limited junction. `RS = 0` is the historical direct `pnjlim` on
/// the terminal (== internal) voltage, bit-identical.
fn limited_diode_voltage(vnew: f64, vold: f64, model: &DiodeModel, temperature_k: f64) -> f64 {
    let vt = model.emission * model.thermal_voltage;
    let saturation_current = model.saturation_current_at_temperature(temperature_k);
    let vcrit = diode_critical_voltage(vt, saturation_current);
    if model.rs == 0.0 {
        let limited = pnjlim(vnew, vold, vt, vcrit);
        return limited_breakdown_voltage(limited, vold, vt, model.bv, model.has_breakdown());
    }
    let vj_new = diode_internal_voltage(vnew, saturation_current, vt, vcrit, model);
    let vj_old = diode_internal_voltage(vold, saturation_current, vt, vcrit, model);
    let vj_lim = pnjlim(vj_new, vj_old, vt, vcrit);
    let vj_lim = limited_breakdown_voltage(vj_lim, vj_old, vt, model.bv, model.has_breakdown());
    let current = diode_junction_at(vj_lim, saturation_current, vt, vcrit, model).current;
    vj_lim + model.rs * current
}

/// Past-knee step limiting for the breakdown exponential, applied to
/// the internal voltage after [`pnjlim`] (which limits the forward
/// Shockley excursion but passes a reverse step from a non-negative
/// previous iterate through unlimited — harmless for the saturating
/// reverse Shockley current, fatal for the exponential breakdown
/// branch evaluated arbitrarily far past the knee, where the capped
/// current/conductance pair sends Newton to absurd voltages).
///
/// In overdrive-below-the-knee coordinates `u = -(Vj + BV) > 0` past
/// the knee, an evaluated point may move at most `2 * vt` deeper
/// than the previous evaluated point (or at most `2 * vt` past the
/// knee from a not-yet-past-knee previous point, where the branch
/// current is at most `IBV * e^2`). Moves back toward the knee and
/// steps within `2 * vt` pass through unchanged, so near a solution
/// the iteration is exact Newton. Inert when breakdown is inactive.
fn limited_breakdown_voltage(
    vnew: f64,
    vold: f64,
    vt: f64,
    bv: f64,
    breakdown_active: bool,
) -> f64 {
    if !breakdown_active || vt <= 0.0 || bv <= 0.0 {
        return vnew;
    }
    let u_new = -(vnew + bv);
    if u_new <= 0.0 {
        return vnew;
    }
    let u_old = -(vold + bv);
    let max_u = if u_old > 0.0 {
        u_old + 2.0 * vt
    } else {
        2.0 * vt
    };
    if u_new > max_u { -bv - max_u } else { vnew }
}

/// Real MNA system being stamped.
///
/// The matrix is assembled sparsely; the Newton loop's [`SolverKind`] decides
/// whether it is copied into a dense LU or solved iteratively.
struct RealSystem {
    matrix: SparseMatrix,
    rhs: Vec<f64>,
    nodes: usize,
}

/// Outcome of one Newton solve: the accepted solution or the error, plus the
/// number of iterations spent.
///
/// `branch_scales` is the KCL row term scale of every unknown captured at the
/// converging iteration (zero for node voltages, the row scale for branch
/// currents; see the scale computation in `newton_with_accuracy`). It is empty
/// on failure. The PSS outer iteration threads the final step's scales into
/// its branch tolerance; the legacy transient paths ignore the field.
struct NewtonAttempt {
    solution: Result<Solution, SimError>,
    iterations: usize,
    branch_scales: Vec<f64>,
}

impl RealSystem {
    fn new(size: usize, nodes: usize) -> Self {
        RealSystem {
            matrix: SparseMatrix::zeros(size),
            rhs: vec![0.0; size],
            nodes,
        }
    }

    /// Stamps a conductance between two nodes (ground is node 0).
    fn add_g(&mut self, a: usize, b: usize, value: f64) {
        let n = self.nodes;
        if a > 0 && a < n {
            self.matrix.add(a - 1, a - 1, value);
        }
        if b > 0 && b < n {
            self.matrix.add(b - 1, b - 1, value);
        }
        if a > 0 && b > 0 && a < n && b < n {
            self.matrix.add(a - 1, b - 1, -value);
            self.matrix.add(b - 1, a - 1, -value);
        }
    }

    /// Stamps a current injected into `node` (positive flows into the node).
    fn add_i(&mut self, node: usize, value: f64) {
        if node > 0 && node < self.nodes {
            self.rhs[node - 1] += value;
        }
    }

    /// Stamps a voltage-source-style branch: `v(a) - v(b) = value`.
    fn voltage_branch(&mut self, nodes: usize, a: usize, b: usize, row: usize, value: f64) {
        if a > 0 && a < nodes {
            self.matrix.add(a - 1, row, 1.0);
            self.matrix.add(row, a - 1, 1.0);
        }
        if b > 0 && b < nodes {
            self.matrix.add(b - 1, row, -1.0);
            self.matrix.add(row, b - 1, -1.0);
        }
        self.rhs[row] += value;
    }
}

fn complex_g(matrix: &mut Matrix<Complex>, a: usize, b: usize, nodes: usize, value: Complex) {
    if a > 0 && a < nodes {
        matrix.add(a - 1, a - 1, value);
    }
    if b > 0 && b < nodes {
        matrix.add(b - 1, b - 1, value);
    }
    if a > 0 && b > 0 && a < nodes && b < nodes {
        matrix.add(a - 1, b - 1, -value);
        matrix.add(b - 1, a - 1, -value);
    }
}

fn complex_branch(matrix: &mut Matrix<Complex>, nodes: usize, a: usize, b: usize, row: usize) {
    let one = Complex::real(1.0);
    let minus_one = Complex::real(-1.0);
    if a > 0 && a < nodes {
        matrix.add(a - 1, row, one);
        matrix.add(row, a - 1, one);
    }
    if b > 0 && b < nodes {
        matrix.add(b - 1, row, minus_one);
        matrix.add(row, b - 1, minus_one);
    }
}

#[allow(clippy::too_many_arguments)]
fn complex_mosfet(
    matrix: &mut Matrix<Complex>,
    nodes: usize,
    drain: usize,
    gate: usize,
    source: usize,
    bulk: usize,
    gm: f64,
    gds: f64,
    gmb: f64,
) {
    let gd = Complex::real(gds);
    let gg = Complex::real(gm);
    let gs = Complex::real(-(gm + gds + gmb));
    let gb = Complex::real(gmb);
    for (row, sign) in [(drain, 1.0), (source, -1.0)] {
        if row == 0 || row >= nodes {
            continue;
        }
        for (column, value) in [(drain, gd), (gate, gg), (source, gs), (bulk, gb)] {
            if column == 0 || column >= nodes {
                continue;
            }
            matrix.add(row - 1, column - 1, value * Complex::real(sign));
        }
    }
}

/// Solve-entry diode card guard, called where a diode card first enters
/// stamp computation (the operating-point stamp and the AC stamp), before
/// the limiter or [`diode_current_at_temperature`] evaluates it. A
/// hand-built card with a non-positive or non-finite saturation current,
/// emission coefficient, or thermal voltage (or a non-finite `xti`) would
/// otherwise produce a NaN critical voltage and panic inside the
/// evaluator's `f64::clamp`; the card's own validation
/// ([`DiodeModel::validate`]) names the offending field, and this wrapper
/// names the device. `Circuit::diode` stays infallible, so this is the
/// guard that keeps hand-built circuits honest.
pub(crate) fn validate_diode_card(name: &str, model: &DiodeModel) -> Result<(), SimError> {
    model
        .validate()
        .map_err(|error| invalid(format!("diode '{name}' has an invalid card: {error}")))
}

/// Diode current and conductance with a junction-voltage-limited exponential,
/// at the nominal temperature (the historical evaluation). Retained as
/// the nominal-temperature entry point; circuit stamps use
/// [`diode_current_at_temperature`] with the circuit temperature.
#[allow(dead_code)]
fn diode_current(v: f64, model: &DiodeModel) -> (f64, f64) {
    diode_current_at_temperature(v, model, icstudio_models::NOMINAL_TEMPERATURE_K)
}

/// [`diode_current`] at device temperature `temperature_k` (K): only the
/// saturation current moves, through the card's `xti` power law
/// ([`DiodeModel::saturation_current_at_temperature`]); the explicit
/// `thermal_voltage` field and the limiting are unchanged. At the nominal
/// temperature, or with `xti = 0.0`, this is bit-identical to
/// [`diode_current`].
pub(crate) fn diode_current_at_temperature(
    v: f64,
    model: &DiodeModel,
    temperature_k: f64,
) -> (f64, f64) {
    let saturation_current = model.saturation_current_at_temperature(temperature_k);
    let vt = model.emission * model.thermal_voltage;
    // The critical voltage bounds the exponential so Newton stays finite.
    // Shared with the pnjlim limiter so both see the identical cap.
    let vcrit = diode_critical_voltage(vt, saturation_current);
    if model.rs == 0.0 && !model.has_breakdown() {
        // Historical subset evaluation, operation-for-operation: with
        // every completeness field at its default this path is
        // bit-identical to the pre-completeness evaluator.
        let effective = v.min(vcrit);
        let x = (effective / vt).clamp(-100.0, vcrit / vt);
        let exponential = x.exp();
        let current = saturation_current * (exponential - 1.0);
        let conductance = saturation_current / vt * exponential;
        return (current, conductance);
    }
    let vj = diode_internal_voltage(v, saturation_current, vt, vcrit, model);
    let junction = diode_junction_at(vj, saturation_current, vt, vcrit, model);
    // Terminal stamp conductance with series resistance: differentiating
    // `Id = Idj(Vj)`, `Vj = Vd - Id * RS` gives
    // `dId/dVd = gd_j / (1 + RS * gd_j)` (the stamp-convention junction
    // conductance above), so stamps and noise see the terminal value.
    let conductance = if model.rs == 0.0 {
        junction.conductance_stamp
    } else {
        junction.conductance_stamp / (1.0 + model.rs * junction.conductance_stamp)
    };
    (junction.current, conductance)
}

/// One intrinsic-junction evaluation at internal voltage `vj`: the
/// capped Shockley current (plus the capped breakdown branch when
/// active), its stamp conductance (the historical returned
/// conductance, kept at the cap value in capped regions), its true
/// derivative `dId/dVj` (zero where a clamp is active), and the
/// capped Shockley exponential the diffusion charge reuses.
struct DiodeJunction {
    current: f64,
    conductance_stamp: f64,
    conductance_true: f64,
    exponential: f64,
    shock_uncapped: bool,
}

fn diode_junction_at(
    vj: f64,
    saturation_current: f64,
    vt: f64,
    vcrit: f64,
    model: &DiodeModel,
) -> DiodeJunction {
    let effective = vj.min(vcrit);
    let x = (effective / vt).clamp(-100.0, vcrit / vt);
    let exponential = x.exp();
    let raw = vj / vt;
    // The Shockley true derivative is the stamp value inside the
    // uncapped window and zero on either clamp (above `vcrit` the
    // capped current is constant; below `-100 * vt` the floored
    // exponent is constant).
    let shock_uncapped = raw <= vcrit / vt && raw >= -100.0;
    let shock_current = saturation_current * (exponential - 1.0);
    let shock_conductance = saturation_current / vt * exponential;
    let mut current = shock_current;
    let mut conductance_stamp = shock_conductance;
    let mut conductance_true = if shock_uncapped {
        shock_conductance
    } else {
        0.0
    };
    if model.has_breakdown() && vj < -model.bv {
        // `Id += -IBV * exp(-(Vj + BV) / vt)`, exponent capped at the
        // same `vcrit / vt` bound the Shockley branch uses, so the
        // branch is finite (never inf/NaN from a valid card) however
        // far below the knee `vj` sits. Its derivative wrt `Vj` is
        // positive (`IBV / vt * exp(...)`), zero-true past the cap.
        let y_raw = -(vj + model.bv) / vt;
        let y = y_raw.min(vcrit / vt);
        let breakdown_exponential = y.exp();
        current += -model.ibv * breakdown_exponential;
        let breakdown_conductance = model.ibv / vt * breakdown_exponential;
        conductance_stamp += breakdown_conductance;
        if y_raw < vcrit / vt {
            conductance_true += breakdown_conductance;
        }
    }
    DiodeJunction {
        current,
        conductance_stamp,
        conductance_true,
        exponential,
        shock_uncapped,
    }
}

/// Internal junction voltage for a terminal voltage `v`:
/// `Vj = v - RS * Id_junction(Vj)`, solved by bisection on `Vj`
/// (the residual `Vj + RS * Id_junction(Vj) - v` is monotone
/// non-decreasing in `Vj`, mirroring the BSIM4 `RDS` bisection in
/// `icstudio-models`). The bracket uses the capped junction-current
/// bounds: the Shockley cap `Is (exp(vcrit/vt) - 1)` above and the
/// floored-Shockley-plus-capped-breakdown bound below, so the root
/// always lies inside `[v - RS * Id_max, v - RS * Id_min]`.
/// `RS = 0` returns `v` unchanged.
fn diode_internal_voltage(
    v: f64,
    saturation_current: f64,
    vt: f64,
    vcrit: f64,
    model: &DiodeModel,
) -> f64 {
    if model.rs == 0.0 {
        return v;
    }
    let id_max = saturation_current * ((vcrit / vt).exp() - 1.0);
    let mut id_min = saturation_current * ((-100.0_f64).exp() - 1.0);
    if model.has_breakdown() {
        id_min += -model.ibv * (vcrit / vt).exp();
    }
    let residual = |vj: f64| {
        vj + model.rs * diode_junction_at(vj, saturation_current, vt, vcrit, model).current - v
    };
    let mut low = v - model.rs * id_max;
    let mut high = v - model.rs * id_min;
    if high < low {
        std::mem::swap(&mut low, &mut high);
    }
    for _ in 0..100 {
        let middle = 0.5 * (low + high);
        if high - low <= 1.0e-14 * middle.abs().max(1.0) {
            break;
        }
        if residual(middle) > 0.0 {
            high = middle;
        } else {
            low = middle;
        }
    }
    0.5 * (low + high)
}

/// True terminal derivative `dId/dVd` at device temperature: the
/// derivative of the current [`diode_current_at_temperature`]
/// actually returns, including the series-resistance factor
/// `gd_term_true = gd_j_true / (1 + RS * gd_j_true)` and zero in
/// capped regions. This is the HB/PAC Jacobian convention (a
/// Jacobian must differentiate the evaluated residual); stamps and
/// noise keep the returned stamp conductance instead.
pub(crate) fn diode_true_conductance_at_temperature(
    v: f64,
    model: &DiodeModel,
    temperature_k: f64,
) -> f64 {
    let saturation_current = model.saturation_current_at_temperature(temperature_k);
    let vt = model.emission * model.thermal_voltage;
    let vcrit = diode_critical_voltage(vt, saturation_current);
    let vj = diode_internal_voltage(v, saturation_current, vt, vcrit, model);
    let junction = diode_junction_at(vj, saturation_current, vt, vcrit, model);
    if model.rs == 0.0 {
        junction.conductance_true
    } else {
        junction.conductance_true / (1.0 + model.rs * junction.conductance_true)
    }
}

/// Floor on `1 - Vj/PB` in the diode junction charge, mirroring the
/// Level-1 junction-charge clamp (`JUNCTION_ARGUMENT_FLOOR` there):
/// beyond `Vj = PB * (1 - floor)` the charge continues linearly at
/// the clamped capacitance instead of diverging at `Vj = PB`.
const DIODE_JUNCTION_ARGUMENT_FLOOR: f64 = 0.05;

/// Diode terminal charge `Q(Vj)` (anode charge; cathode is `-Q`) at
/// the internal voltage `vj`, and its true internal capacitance
/// `dQ/dVj`:
///
/// - diffusion: `TT * Is * (exp_capped(Vj) - 1) / vt`, reusing the
///   conduction branch's capped exponential (true derivative zero
///   where that cap/floor is active);
/// - junction (`CJO > 0`, `PB` validated in `(0, 10]`):
///   `CJO * PB / (1 - M) * (1 - (1 - Vj/PB)^(1 - M))` for
///   `Vj <= PB * (1 - floor)`, continued linearly at the clamped
///   capacitance `CJO * floor^(-M)` beyond it (the Level-1
///   `junction_charge` pattern); at `M = 1` the formula's limit
///   `-CJO * PB * ln(1 - Vj/PB)` is used so the validated endpoint
///   stays finite. Derivative `CJO * (1 - Vj/PB)^(-M)` inside.
fn diode_charge_at_internal(
    vj: f64,
    saturation_current: f64,
    vt: f64,
    junction: &DiodeJunction,
    model: &DiodeModel,
) -> (f64, f64) {
    let mut charge = 0.0;
    let mut capacitance = 0.0;
    if model.tt > 0.0 {
        charge += model.tt * saturation_current * (junction.exponential - 1.0) / vt;
        if junction.shock_uncapped {
            // Exact derivative of the diffusion charge above wrt Vj
            // (`TT * Is * exp / vt^2`); zero where the conduction cap
            // makes the charge constant.
            capacitance += model.tt * saturation_current / (vt * vt) * junction.exponential;
        }
    }
    if model.cjo > 0.0 && model.pb > 0.0 {
        let pb = model.pb;
        let clamp_voltage = pb * (1.0 - DIODE_JUNCTION_ARGUMENT_FLOOR);
        let clamped_charge = |argument: f64| {
            if model.m == 1.0 {
                -model.cjo * pb * argument.ln()
            } else {
                model.cjo * pb / (1.0 - model.m) * (1.0 - argument.powf(1.0 - model.m))
            }
        };
        if vj <= clamp_voltage {
            let argument = 1.0 - vj / pb;
            charge += clamped_charge(argument);
            capacitance += model.cjo * argument.powf(-model.m);
        } else {
            let clamped_capacitance = model.cjo * DIODE_JUNCTION_ARGUMENT_FLOOR.powf(-model.m);
            charge += clamped_charge(DIODE_JUNCTION_ARGUMENT_FLOOR)
                + clamped_capacitance * (vj - clamp_voltage);
            capacitance += clamped_capacitance;
        }
    }
    (charge, capacitance)
}

/// Diode anode charge and terminal capacitance `dQ/dVd` at a
/// terminal voltage and device temperature. The terminal
/// capacitance is the internal `dQ/dVj` times the true internal-
/// voltage derivative `dVj/dVd = 1 / (1 + RS * gd_j_true)`, so with
/// `RS > 0` the charge seen from the terminals is the charge at the
/// solved internal voltage, differentiated through the implicit
/// solve. Zero charge/capacitance for a charge-free card.
pub(crate) fn diode_charge_at_temperature(
    v: f64,
    model: &DiodeModel,
    temperature_k: f64,
) -> (f64, f64) {
    if !model.has_charges() {
        return (0.0, 0.0);
    }
    let saturation_current = model.saturation_current_at_temperature(temperature_k);
    let vt = model.emission * model.thermal_voltage;
    let vcrit = diode_critical_voltage(vt, saturation_current);
    let vj = diode_internal_voltage(v, saturation_current, vt, vcrit, model);
    let junction = diode_junction_at(vj, saturation_current, vt, vcrit, model);
    let (charge, internal_capacitance) =
        diode_charge_at_internal(vj, saturation_current, vt, &junction, model);
    let capacitance = if model.rs == 0.0 {
        internal_capacitance
    } else {
        internal_capacitance / (1.0 + model.rs * junction.conductance_true)
    };
    (charge, capacitance)
}

/// Linearised MOSFET drain current and its derivatives.
pub(crate) struct MosfetPoint {
    pub(crate) current: f64,
    pub(crate) gm: f64,
    pub(crate) gds: f64,
    pub(crate) gmb: f64,
}

/// Level-1 operating point at device temperature `temperature_k` (K):
/// the conduction `kp` (hence `beta`) scales by the card's `ute` mobility
/// factor and the primitive's threshold magnitude carries the `kt1`
/// shift. At the nominal temperature, or with `kt1 = ute = 0.0`, this is
/// the nominal-temperature operating point. The OP/AC stamps and the
/// OP-noise path both call this form with the effective temperature
/// (the former nominal-only wrapper was removed once callerless).
#[allow(clippy::too_many_arguments)]
pub(crate) fn mosfet_operating_point_at_temperature(
    drain: f64,
    gate: f64,
    source: f64,
    bulk: f64,
    width: f64,
    length: f64,
    model: &MosfetModel,
    temperature_k: f64,
) -> MosfetPoint {
    let factor = model.mobility_temperature_factor(temperature_k);
    let beta = if factor == 1.0 {
        model.kp * width / length
    } else {
        model.kp * width / length * factor
    };
    let (vgs, vds, vbs, polarity) = match model.kind {
        MosfetKind::Nmos => (gate - source, drain - source, bulk - source, 1.0),
        MosfetKind::Pmos => (source - gate, source - drain, source - bulk, -1.0),
    };
    let (id, gm, gds, gmb) = primitive_with_swap(vgs, vds, vbs, model, beta, temperature_k);
    MosfetPoint {
        current: polarity * id,
        gm,
        gds,
        gmb,
    }
}

/// Linearised BSIM4-subset drain current and its derivatives.
///
/// Polarity and reverse mode are both part of the card itself
/// ([`Bsim4Subset::terminal_currents`] mirrors a PMOS card's biases and
/// negates its current, and swaps drain/source for negative forward
/// `Vds`), so the returned derivatives are already with respect to the
/// given terminal voltages for either polarity -- the same contract
/// [`mosfet_operating_point_at_temperature`] reaches via its explicit
/// polarity mirror. This wrapper therefore needs no polarity branch of
/// its own; mirroring inside the card is what makes the harmonic-balance
/// and noise consumers of this function (and of
/// [`Bsim4Subset::terminal_charges`] directly) agree with the
/// operating-point/AC stamps for a PMOS device.
fn bsim4_operating_point(
    drain: f64,
    gate: f64,
    source: f64,
    bulk: f64,
    card: &Bsim4Subset,
) -> MosfetPoint {
    // The binder (and the `bsim4_mosfet` builder guard) refuse cards
    // with a nonzero binning coefficient; reaching this evaluator with
    // one means a card was mutated after binding, which must not pass
    // silently in a debug build.
    debug_assert!(
        card.binning_refusal().is_none(),
        "BSIM4-subset evaluator reached with nonzero binning coefficient {:?}: \
         binning is refused at bind time (see Bsim4Subset::binning_refusal)",
        card.binning_refusal()
    );
    let currents = card.terminal_currents(gate - source, drain - source, bulk - source);
    MosfetPoint {
        current: currents.id,
        gm: currents.gm,
        gds: currents.gds,
        gmb: currents.gmb,
    }
}

/// The symmetric Level-1 primitive: for `vds < 0` the drain and source roles are
/// exchanged so the device stays physical and Newton stays stable.
fn primitive_with_swap(
    vgs: f64,
    vds: f64,
    vbs: f64,
    model: &MosfetModel,
    beta: f64,
    temperature_k: f64,
) -> (f64, f64, f64, f64) {
    if vds >= 0.0 {
        return primitive(vgs, vds, vbs, model, beta, temperature_k);
    }
    let (id, gm, gds, gmb) = primitive(vgs - vds, -vds, vbs - vds, model, beta, temperature_k);
    (-id, -gm, gm + gds + gmb, -gmb)
}

/// Level-1 threshold magnitude at body bias `vbs` (n-channel forward frame,
/// so PMOS biases arrive mirrored), and the body-effect square-root argument.
fn level1_threshold(vbs: f64, model: &MosfetModel, temperature_k: f64) -> (f64, f64) {
    let body_argument = (model.phi - vbs).max(0.0);
    let threshold = model.vto
        + model.threshold_temperature_shift(temperature_k)
        + if model.gamma == 0.0 {
            0.0
        } else {
            model.gamma * (body_argument.sqrt() - model.phi.sqrt())
        };
    (threshold, body_argument)
}

/// Where a MOSFET sits on its curve. A device with `vds` reversed is judged
/// with drain and source exchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MosRegion {
    Cutoff,
    Triode,
    Saturation,
}

impl MosRegion {
    pub fn name(self) -> &'static str {
        match self {
            MosRegion::Cutoff => "cutoff",
            MosRegion::Triode => "triode",
            MosRegion::Saturation => "saturation",
        }
    }
}

/// One MOSFET's bias and small-signal values at a DC solution.
///
/// Voltages are terminal differences as wired and `id` flows into the drain,
/// so a conducting PMOS has negative `vgs`, `vds`, `vth`, `vdsat` and `id`.
/// When `reversed`, the terminal wired as drain is acting as source: `vth`,
/// `vdsat` and `region` describe that exchanged device.
#[derive(Debug, Clone, PartialEq)]
pub struct MosBias {
    pub name: String,
    pub region: MosRegion,
    pub reversed: bool,
    pub id: f64,
    pub vgs: f64,
    pub vds: f64,
    pub vbs: f64,
    pub vth: f64,
    pub vdsat: f64,
    pub gm: f64,
    pub gds: f64,
    pub gmb: f64,
}

/// Drain current and its derivatives with respect to `vgs`, `vds`, and `vbs`.
///
/// `beta` already carries the `ute` mobility factor (see
/// [`mosfet_operating_point_at_temperature`]); the threshold magnitude
/// additionally carries the card's `kt1` shift at `temperature_k` (K),
/// which is exactly zero at the nominal temperature or for `kt1 = 0.0`.
fn primitive(
    vgs: f64,
    vds: f64,
    vbs: f64,
    model: &MosfetModel,
    beta: f64,
    temperature_k: f64,
) -> (f64, f64, f64, f64) {
    let (threshold, body_argument) = level1_threshold(vbs, model, temperature_k);
    let overdrive = vgs - threshold;
    if overdrive <= 0.0 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let (id, gm, gds) = if vds < overdrive {
        (
            beta * (overdrive * vds - vds * vds / 2.0) * (1.0 + model.lambda * vds),
            beta * vds * (1.0 + model.lambda * vds),
            beta * (overdrive - vds) * (1.0 + model.lambda * vds)
                + model.lambda * beta * (overdrive * vds - vds * vds / 2.0),
        )
    } else {
        (
            0.5 * beta * overdrive * overdrive * (1.0 + model.lambda * vds),
            beta * overdrive * (1.0 + model.lambda * vds),
            0.5 * beta * overdrive * overdrive * model.lambda,
        )
    };
    let gmb = if model.gamma == 0.0 || body_argument <= 0.0 {
        0.0
    } else {
        // Raising the body lowers the threshold, so current rises with it.
        gm * model.gamma / (2.0 * body_argument.sqrt())
    };
    (id, gm, gds, gmb)
}

#[allow(clippy::too_many_arguments)]
fn stamp_mosfet(
    system: &mut RealSystem,
    nodes: usize,
    drain: usize,
    gate: usize,
    source: usize,
    bulk: usize,
    point: &MosfetPoint,
    voltages: (f64, f64, f64, f64),
) {
    let gd = point.gds;
    let gg = point.gm;
    let gs = -(point.gm + point.gds + point.gmb);
    let gb = point.gmb;
    let (vd, vg, vs, vb) = voltages;
    let equivalent = point.current - (gd * vd + gg * vg + gs * vs + gb * vb);
    for (row, sign) in [(drain, 1.0), (source, -1.0)] {
        if row == 0 || row >= nodes {
            continue;
        }
        for (column, value) in [(drain, gd), (gate, gg), (source, gs), (bulk, gb)] {
            if column == 0 || column >= nodes {
                continue;
            }
            system.matrix.add(row - 1, column - 1, sign * value);
        }
    }
    system.add_i(drain, -equivalent);
    system.add_i(source, equivalent);
}

/// Forward-frame `(Vgs, Vds, Vbs)` for a Level-1 device at terminal
/// voltages `(Vd, Vg, Vs, Vb)`: the same mirror `mosfet_operating_point`
/// applies to the conduction primitive.
fn forward_frame(kind: MosfetKind, (vd, vg, vs, vb): (f64, f64, f64, f64)) -> (f64, f64, f64, f64) {
    let sign = match kind {
        MosfetKind::Nmos => 1.0,
        MosfetKind::Pmos => -1.0,
    };
    (sign, sign * (vg - vs), sign * (vd - vs), sign * (vb - vs))
}

/// Stamps a Level-1 device's gate/junction displacement currents for one
/// backward-Euler step: `I_k = (Q_k(V) - Q_k(V_prev)) / h` per terminal,
/// linearised exactly like the conduction stamp in [`stamp_mosfet`] and
/// like a discrete capacitor's companion in `stamp_transient_companions`
/// (conductance `C/h` plus a history current). Charges are evaluated at
/// the same fetlim-limited voltages as the conduction current; at a
/// converged step the limit is inactive, so the stamp is exact there.
/// The returned capacitance matrix is in the forward frame; the physical
/// Jacobian `dQ_phys/dV_phys` equals it, because mirroring both the
/// charges and the voltages by the polarity sign cancels (sign squared),
/// and any drain/source swap is already accounted for inside the models
/// evaluation. (For BSIM4 the card returns physical charges and the
/// physical Jacobian directly -- see [`stamp_bsim4_charges`] -- which
/// is the same pair of facts, applied inside `icstudio-models`.)
#[allow(clippy::too_many_arguments)]
fn stamp_level1_charges(
    system: &mut RealSystem,
    nodes: usize,
    terminals: [usize; 4],
    voltages: (f64, f64, f64, f64),
    previous: (f64, f64, f64, f64),
    width: f64,
    length: f64,
    model: &MosfetModel,
    time_step: f64,
    temperature_k: f64,
) {
    let forward = |v: (f64, f64, f64, f64)| {
        let (sign, vgs, vds, vbs) = forward_frame(model.kind, v);
        (
            sign,
            model.terminal_charges_at_temperature(vgs, vds, vbs, width, length, temperature_k),
        )
    };
    let (sign, now) = forward(voltages);
    let (_, before) = forward(previous);
    stamp_charge_currents(
        system,
        nodes,
        terminals,
        voltages,
        physical_charges(&now, sign),
        now.capacitance,
        physical_charges(&before, sign),
        time_step,
    );
}

/// [`stamp_level1_charges`] for the BSIM4 subset. The polarity mirror
/// lives inside the card: `terminal_charges` already returns physical
/// terminal charges (negated forward charges on mirrored biases for a
/// PMOS card) and the physical capacitance matrix, so the sign passed
/// to [`physical_charges`] here stays `+1` for either polarity -- it is
/// an identity pass-through kept so both stamps share one helper shape,
/// exactly as the Level-1 stamp negates forward charges with its sign
/// because the Level-1 card itself stays in the forward frame.
#[allow(clippy::too_many_arguments)]
fn stamp_bsim4_charges(
    system: &mut RealSystem,
    nodes: usize,
    terminals: [usize; 4],
    voltages: (f64, f64, f64, f64),
    previous: (f64, f64, f64, f64),
    card: &Bsim4Subset,
    time_step: f64,
) {
    let charges =
        |(vd, vg, vs, vb): (f64, f64, f64, f64)| card.terminal_charges(vg - vs, vd - vs, vb - vs);
    let now = charges(voltages);
    let before = charges(previous);
    stamp_charge_currents(
        system,
        nodes,
        terminals,
        voltages,
        physical_charges(&now, 1.0),
        now.capacitance,
        physical_charges(&before, 1.0),
        time_step,
    );
}

/// Stamps one diode's backward-Euler charge currents for one step:
/// anode displacement current `(Q_now - Q_prev) / h` linearised in the
/// terminal voltage `v` with the terminal capacitance `C = dQ/dVd`
/// (conductance `C / h` plus the history companion, exactly the
/// conduction companion shape and the discrete-capacitor companion in
/// `stamp_transient_companions`). The cathode carries the negated
/// charge, so terminal charge sums to zero by construction.
#[allow(clippy::too_many_arguments)]
fn stamp_diode_charges(
    system: &mut RealSystem,
    anode: usize,
    cathode: usize,
    v: f64,
    charge_now: f64,
    capacitance: f64,
    charge_previous: f64,
    time_step: f64,
) {
    let conductance = capacitance / time_step;
    let equivalent = (charge_now - charge_previous) / time_step - conductance * v;
    system.add_g(anode, cathode, conductance);
    system.add_i(anode, -equivalent);
    system.add_i(cathode, equivalent);
}

/// Forward-frame terminal charges `[Qd, Qg, Qs, Qb]` mirrored into the
/// physical frame by the polarity sign.
fn physical_charges(charges: &MosfetCharges, sign: f64) -> [f64; 4] {
    [
        sign * charges.qd,
        sign * charges.qg,
        sign * charges.qs,
        sign * charges.qb,
    ]
}

/// Stamps the linearised backward-Euler charge currents of one device:
/// matrix `J/h` (`J = dQ/dV`) on every terminal row, with the companion
/// history term folded into the right-hand side exactly as
/// [`stamp_mosfet`] folds its equivalent current.
#[allow(clippy::too_many_arguments)]
fn stamp_charge_currents(
    system: &mut RealSystem,
    nodes: usize,
    terminals: [usize; 4],
    voltages: (f64, f64, f64, f64),
    charges_now: [f64; 4],
    capacitance: [[f64; 4]; 4],
    charges_previous: [f64; 4],
    time_step: f64,
) {
    let values = [voltages.0, voltages.1, voltages.2, voltages.3];
    for row in 0..4 {
        let node = terminals[row];
        if node == 0 || node >= nodes {
            continue;
        }
        let mut equivalent = (charges_now[row] - charges_previous[row]) / time_step;
        for column in 0..4 {
            let conductance = capacitance[row][column] / time_step;
            equivalent -= conductance * values[column];
            let column_node = terminals[column];
            if column_node > 0 && column_node < nodes {
                system.matrix.add(node - 1, column_node - 1, conductance);
            }
        }
        system.add_i(node, -equivalent);
    }
}

/// A DC solution: node voltages (index 0 is ground) and branch currents.
#[derive(Debug, Clone, PartialEq)]
pub struct Solution {
    node_names: Vec<String>,
    node_voltages: Vec<f64>,
    branch_currents: Vec<f64>,
}

impl Solution {
    pub fn voltage(&self, node: &str) -> Result<f64, SimError> {
        let index = self
            .node_names
            .iter()
            .position(|name| name == node)
            .ok_or_else(|| invalid(format!("unknown node '{node}'")))?;
        Ok(self.node_voltages[index])
    }

    pub fn voltage_at(&self, node: usize) -> f64 {
        self.node_voltages.get(node).copied().unwrap_or(0.0)
    }

    pub fn branch_current(&self, index: usize) -> f64 {
        self.branch_currents.get(index).copied().unwrap_or(0.0)
    }

    pub fn node_voltages(&self) -> &[f64] {
        &self.node_voltages
    }

    /// Internal unknown vector (node voltages then branch currents).
    fn x(&self) -> Vec<f64> {
        let mut x = self.node_voltages[1..].to_vec();
        x.extend_from_slice(&self.branch_currents);
        x
    }
}

/// A converged operating point and the Newton iterations it took.
#[derive(Debug, Clone, PartialEq)]
pub struct OperatingPoint {
    pub solution: Solution,
    pub iterations: usize,
}

/// A failed operating-point solve and the Newton iterations it spent.
#[derive(Debug, Clone, PartialEq)]
pub struct OperatingPointFailure {
    pub error: SimError,
    pub iterations: usize,
}

/// AC solution at one frequency.
#[derive(Debug, Clone, PartialEq)]
pub struct AcSolution {
    pub frequency: f64,
    pub node_voltages: BTreeMap<String, Complex>,
}

impl AcSolution {
    pub fn voltage(&self, node: &str) -> Result<Complex, SimError> {
        self.node_voltages
            .get(node)
            .copied()
            .ok_or_else(|| invalid(format!("unknown node '{node}'")))
    }
}

/// Transient waveform data.
#[derive(Debug, Clone, PartialEq)]
pub struct TransientSolution {
    pub times: Vec<f64>,
    pub traces: BTreeMap<String, Vec<f64>>,
}

impl TransientSolution {
    /// The exact result set of these waveforms bound to `manifest`: one
    /// signal per non-ground node over the shared time axis.
    pub fn result_set(
        &self,
        manifest: icstudio_results::RunManifest,
    ) -> Result<icstudio_results::ResultSet, SimError> {
        let signals = self
            .traces
            .iter()
            .filter(|(name, _)| name.as_str() != "0")
            .map(|(name, values)| icstudio_results::Signal {
                name: name.clone(),
                unit: "V".to_string(),
                axis: self.times.clone(),
                values: values.clone(),
            });
        icstudio_results::ResultSet::new(manifest, signals)
            .map_err(|error| invalid(error.to_string()))
    }

    pub fn trace(&self, node: &str) -> Result<&[f64], SimError> {
        self.traces
            .get(node)
            .map(Vec::as_slice)
            .ok_or_else(|| invalid(format!("unknown node '{node}'")))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn body_bias_raises_the_threshold_and_gmb_matches_the_current() {
        use icstudio_models::MosfetModel;
        // Source-follower-free bench: every terminal is driven, so `id` can
        // be differenced against the bulk voltage.
        let bias = |mut model: MosfetModel, sign: f64, reverse: f64| {
            model.gamma = 0.4;
            let mut circuit = Circuit::new();
            let (d, g, b) = (circuit.node("d"), circuit.node("g"), circuit.node("b"));
            circuit
                .voltage_source("VD", d, 0, sign * 1.5)
                .voltage_source("VG", g, 0, sign * 1.2)
                .voltage_source("VB", b, 0, sign * -reverse)
                .mosfet("M", d, g, 0, b, 1e-6, 1e-6, model);
            let solution = circuit.operating_point().expect("operating point");
            circuit.mosfet_bias(&solution).remove(0)
        };
        for (model, sign) in [
            (MosfetModel::nmos(0.5, 100e-6), 1.0),
            (MosfetModel::pmos(0.5, 100e-6), -1.0),
        ] {
            let (flat, biased) = (bias(model, sign, 0.0), bias(model, sign, 1.0));
            assert!(
                biased.vth.abs() > flat.vth.abs(),
                "{sign}: {flat:?} {biased:?}"
            );
            assert!(biased.id.abs() < flat.id.abs());
            let step = 1e-5;
            let (up, down) = (bias(model, sign, 1.0 - step), bias(model, sign, 1.0 + step));
            // `up` moves the bulk towards the source by `sign * step`.
            let slope = (up.id - down.id) / (2.0 * sign * step);
            assert!(
                (biased.gmb - slope).abs() < 1e-3 * slope.abs(),
                "{} {slope}",
                biased.gmb
            );
            assert!(biased.gmb > 0.0);
        }
    }

    #[test]
    fn mosfet_bias_reports_region_and_signed_values_for_both_polarities() {
        use crate::MosRegion;
        use icstudio_models::MosfetModel;
        let mut circuit = Circuit::new();
        let (vdd, input, out) = (circuit.node("vdd"), circuit.node("in"), circuit.node("out"));
        let nmos = MosfetModel::nmos(0.5, 100e-6);
        let pmos = MosfetModel::pmos(0.5, 100e-6);
        circuit
            .voltage_source("VDD", vdd, 0, 1.8)
            .voltage_source("VIN", input, 0, 1.8)
            .mosfet("MN", out, input, 0, 0, 1e-6, 1e-6, nmos)
            .mosfet("MP", out, input, vdd, vdd, 1e-6, 1e-6, pmos);
        let solution = circuit.operating_point().expect("operating point");
        let bias = circuit.mosfet_bias(&solution);

        // Input high: the NMOS pulls `out` down (triode), the PMOS is off.
        assert_eq!(bias[0].region, MosRegion::Triode);
        assert_eq!((bias[0].vth, bias[0].vdsat), (0.5, 1.3));
        assert!(bias[0].gds > 0.0);
        assert_eq!(bias[1].region, MosRegion::Cutoff);
        assert_eq!((bias[1].vgs, bias[1].vth, bias[1].id), (0.0, -0.5, 0.0));
        assert!(bias[1].vds < -1.7);
    }

    use super::{
        Circuit, DiodeModel, Waveform, diode_critical_voltage, diode_current_at_temperature,
        limited_diode_voltage, pnjlim,
    };

    fn pulse(period: f64) -> Waveform {
        Waveform::Pulse {
            initial: 0.0,
            pulsed: 1.0,
            delay: 1.0,
            rise: 1.0,
            fall: 1.0,
            width: 2.0,
            period,
        }
    }

    #[test]
    fn pwl_breakpoints_are_interior_sorted_and_deduplicated() {
        // Directly constructed (unvalidated) table: out-of-order and
        // duplicate times, times outside `(0, stop]`, and a point with a
        // non-finite value inside the range.
        let wave = Waveform::Pwl {
            points: vec![
                (3.0, 1.0),
                (-1.0, 0.0),
                (0.0, 0.0),
                (2.0, 1.0),
                (1.0, 0.0),
                (2.0, 9.0),
                (2.5, f64::INFINITY),
                (f64::NAN, 0.0),
            ],
        };
        assert_eq!(wave.breakpoints_until(2.5), vec![1.0, 2.0]);
        // Exterior points only: nothing beyond `stop`, and the range is
        // closed at `stop` but open at 0.
        assert_eq!(wave.breakpoints_until(1.5), vec![1.0]);
        assert_eq!(wave.breakpoints_until(1.0), vec![1.0]);
        assert!(wave.breakpoints_until(0.5).is_empty());
    }

    #[test]
    fn pulse_breakpoints_repeat_per_period_capped_at_stop() {
        // Edges per period: 1, 1+1=2, 2+2=4, 4+1=5; periods repeat at +10.
        assert_eq!(
            pulse(10.0).breakpoints_until(25.0),
            vec![
                1.0, 2.0, 4.0, 5.0, 11.0, 12.0, 14.0, 15.0, 21.0, 22.0, 24.0, 25.0
            ]
        );
        // Capped at `stop`: the second period is cut off entirely.
        assert_eq!(
            pulse(10.0).breakpoints_until(10.0),
            vec![1.0, 2.0, 4.0, 5.0]
        );
        assert_eq!(pulse(10.0).breakpoints_until(4.5), vec![1.0, 2.0, 4.0]);
    }

    #[test]
    fn pulse_breakpoints_with_nonpositive_period_have_no_repeats() {
        for period in [0.0, -10.0, f64::INFINITY] {
            assert_eq!(
                pulse(period).breakpoints_until(25.0),
                vec![1.0, 2.0, 4.0, 5.0],
                "period {period}"
            );
        }
        // Zero rise/fall/width edges collapse and deduplicate.
        let collapsed = Waveform::Pulse {
            initial: 0.0,
            pulsed: 1.0,
            delay: 2.0,
            rise: 0.0,
            fall: 0.0,
            width: 0.0,
            period: 0.0,
        };
        assert_eq!(collapsed.breakpoints_until(10.0), vec![2.0]);
    }

    #[test]
    fn sine_and_degenerate_inputs_have_no_breakpoints() {
        let sine = Waveform::Sine {
            offset: 0.0,
            amplitude: 1.0,
            frequency: 1.0,
            delay: 0.0,
            damping: 0.0,
        };
        assert!(sine.breakpoints_until(10.0).is_empty());

        let pwl = Waveform::Pwl {
            points: vec![(0.0, 0.0), (1.0, 1.0)],
        };
        for stop in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(pwl.breakpoints_until(stop).is_empty(), "pwl stop {stop}");
            assert!(
                pulse(10.0).breakpoints_until(stop).is_empty(),
                "pulse stop {stop}"
            );
        }

        // Non-finite or negative pulse timing is degenerate.
        for bad in [
            Waveform::Pulse {
                initial: 0.0,
                pulsed: 1.0,
                delay: f64::INFINITY,
                rise: 1.0,
                fall: 1.0,
                width: 2.0,
                period: 10.0,
            },
            Waveform::Pulse {
                initial: 0.0,
                pulsed: 1.0,
                delay: 1.0,
                rise: -1.0,
                fall: 1.0,
                width: 2.0,
                period: 10.0,
            },
            Waveform::Pulse {
                initial: 0.0,
                pulsed: 1.0,
                delay: 1.0,
                rise: 1.0,
                fall: 1.0,
                width: 2.0,
                period: f64::NAN,
            },
        ] {
            assert!(bad.breakpoints_until(25.0).is_empty());
        }
    }

    #[test]
    fn circuit_breakpoints_collect_from_voltage_and_current_sources() {
        let mut circuit = Circuit::new();
        let node = circuit.node("out");
        let ground = circuit.ground();
        // DC source: no waveform, contributes nothing.
        circuit.voltage_source("VDC", node, ground, 1.0);
        circuit.voltage_waveform(
            "V1",
            node,
            ground,
            Waveform::Pwl {
                points: vec![(0.0, 0.0), (2.0, 1.0), (4.0, 1.0)],
            },
        );
        circuit.current_waveform("I1", node, ground, pulse(10.0));
        circuit.current_pulse("I2", node, ground, 0.0, 1.0, 4.0, 1.0, 1.0, 0.0);
        // Sine voltage source: contributes nothing.
        circuit.voltage_waveform(
            "VS",
            node,
            ground,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1.0,
                delay: 0.0,
                damping: 0.0,
            },
        );

        // PWL {2, 4} + pulse(period 10) {1, 2, 4, 5} + current_pulse
        // (delay 4, rise = fall = 1, width 1, period 0) {4, 5, 6, 7},
        // merged, sorted, deduplicated; 11+ is past the stop of 10.
        let expected = vec![1.0, 2.0, 4.0, 5.0, 6.0, 7.0];
        assert_eq!(circuit.source_breakpoints_until(10.0), expected);
        assert_eq!(circuit.breakpoints_until(10.0), expected);
        assert!(circuit.source_breakpoints_until(f64::NAN).is_empty());
    }

    /// Hand-computed pnjlim branches. Unless stated otherwise the pure
    /// limiter is exercised at `vt = 0.05` (so `2 * vt = 0.1`) and
    /// `vcrit = 1.0`; every expected value below is the branch formula
    /// evaluated by hand, not by calling the code under test.
    #[test]
    fn pnjlim_forward_log_branch_from_positive_vold() {
        // vnew=2.6 > vcrit, vold=0.6 > 0, dv=2.0 > 0.1:
        // arg = 1 + 2.0/0.05 = 41, vlim = 0.6 + 0.05*ln(41).
        let vlim = pnjlim(2.6, 0.6, 0.05, 1.0);
        assert!(
            (vlim - 0.785_678_603_335_215_4).abs() <= 1e-12,
            "log branch: {vlim}"
        );
    }

    #[test]
    fn pnjlim_forward_arg_nonpositive_falls_back_to_vcrit() {
        // vnew=1.2 > vcrit, vold=2.0 > 0, dv=-0.8 (|dv| > 0.1):
        // arg = 1 - 0.8/0.05 = -15 <= 0, so vlim = vcrit.
        assert_eq!(pnjlim(1.2, 2.0, 0.05, 1.0), 1.0);
    }

    #[test]
    fn pnjlim_forward_log_branch_from_nonpositive_vold() {
        // vnew=2.0 > vcrit, dv > 0.1: vlim = vt*ln(vnew/vt)
        // = 0.05*ln(40), independently of which non-positive vold
        // (0 or negative) the iteration came from.
        for vold in [0.0, -0.4] {
            let vlim = pnjlim(2.0, vold, 0.05, 1.0);
            assert!(
                (vlim - 0.184_443_972_705_696_82).abs() <= 1e-12,
                "vold {vold}: {vlim}"
            );
        }
    }

    #[test]
    fn pnjlim_negative_side_linear_limiting_below_vcrit() {
        // vnew=-0.8 <= vcrit, both negative, dv=-0.6 (|dv| > 0.1):
        // vlim = (vold + vnew)/2 = (-0.2 - 0.8)/2.
        assert_eq!(pnjlim(-0.8, -0.2, 0.05, 1.0), -0.5);
    }

    #[test]
    fn pnjlim_below_vcrit_positive_step_passes_through() {
        // vnew=0.8 <= vcrit on the positive side: no limiting, however
        // large the step from vold=0.1.
        assert_eq!(pnjlim(0.8, 0.1, 0.05, 1.0), 0.8);
        // A downward crossing to a negative vnew with vold >= 0 is not
        // the negative-negative branch either.
        assert_eq!(pnjlim(-0.8, 0.3, 0.05, 1.0), -0.8);
    }

    #[test]
    fn pnjlim_small_step_passes_through_everywhere() {
        // |dv| <= 2*vt = 0.1: unchanged above vcrit...
        assert_eq!(pnjlim(1.25, 1.20, 0.05, 1.0), 1.25);
        // ...and on the negative side (no halving of a small step).
        assert_eq!(pnjlim(-0.23, -0.20, 0.05, 1.0), -0.23);
        // Exactly at the boundary |dv| = 2*vt the classic condition
        // (strictly greater) leaves the iterate unchanged. Binary-exact
        // numbers: vt=0.25, dv = 1.5 - 1.0 = 0.5 = 2*vt.
        assert_eq!(pnjlim(1.5, 1.0, 0.25, 1.0), 1.5);
    }

    #[test]
    fn pnjlim_scales_with_emission_scaling_of_vt() {
        // N = 2 over Vt = 0.025852 gives vt = 0.051704; with
        // Is = 1e-14, vcrit = vt*ln(vt/(sqrt(2)*Is)) = 1.4956621645...
        let vt = 0.051_704;
        let vcrit = diode_critical_voltage(vt, 1e-14);
        assert!(
            (vcrit - 1.495_662_164_508_124_5).abs() <= 1e-12,
            "vcrit at N=2: {vcrit}"
        );
        // Log branch: vold=0.6, vnew=2.6 (>vcrit, dv=2.0 > 2*vt):
        // vlim = 0.6 + vt*ln(1 + 2.0/vt).
        let vlim = pnjlim(2.6, 0.6, vt, vcrit);
        assert!(
            (vlim - 0.790_316_777_841_116_4).abs() <= 1e-12,
            "N=2 log branch: {vlim}"
        );

        // The model-facing wrapper derives the same vt/vcrit from an
        // N=2 card (xti=0, so the temperature cannot move Is here).
        let model = DiodeModel {
            emission: 2.0,
            ..DiodeModel::default()
        };
        let wrapped = limited_diode_voltage(2.6, 0.6, &model, 300.15);
        assert!(
            (wrapped - 0.790_316_777_841_116_4).abs() <= 1e-12,
            "wrapped N=2 log branch: {wrapped}"
        );
        // vold <= 0 branch through the wrapper: vt*ln(3.0/vt).
        let wrapped = limited_diode_voltage(3.0, -0.1, &model, 300.15);
        assert!(
            (wrapped - 0.209_961_279_427_633_8).abs() <= 1e-12,
            "wrapped N=2 vold<=0 branch: {wrapped}"
        );
        // Default card: vcrit = 0.025852*ln(0.025852/(sqrt(2)*1e-14)).
        let vcrit_default = diode_critical_voltage(0.025_852, 1e-14);
        assert!(
            (vcrit_default - 0.729_911_841_342_226_4).abs() <= 1e-12,
            "vcrit default: {vcrit_default}"
        );
    }

    /// Cross-platform diode evaluator gate: constants recorded from the
    /// pre-completeness evaluator (default card, 300.15 K) before the
    /// RS/charge/breakdown fields existed are verified within tight relative
    /// tolerance (`1e-12`) across platforms, while same-process repeatability
    /// is verified bit-identically with `.to_bits()`.
    #[test]
    fn legacy_diode_defaults_are_bit_identical() {
        let model = DiodeModel::default();
        // (v, current bits, conductance bits, noise-psd bits)
        let cases: [(f64, u64, u64, u64); 7] = [
            (
                -1.0,
                13620719926542150555,
                4170090910438755424,
                4120973226964401973,
            ),
            (
                -0.3,
                13620719868707059052,
                4346051746935489668,
                4120973269739953935,
            ),
            (0.0, 0, 4421189340156741536, 4125479168136839165),
            (
                0.3,
                4472870317280212298,
                4496494927733260453,
                4203230322395415324,
            ),
            (
                0.6,
                4548490511225413921,
                4572006284989181541,
                4278828654563436596,
            ),
            (
                0.7,
                4573276489697341772,
                4597178120504820535,
                4303780675010309036,
            ),
            (
                1.0,
                4580926108571241408,
                4604544271217802181,
                4311282752363394828,
            ),
        ];
        let close = |actual: f64, expected: f64, label: &str| {
            let tol = 1e-12 * expected.abs().max(1e-30);
            assert!(
                (actual - expected).abs() <= tol,
                "{label}: actual={actual:e} expected={expected:e}"
            );
        };
        for (v, i_bits, g_bits, psd_bits) in cases {
            let expected_i = f64::from_bits(i_bits);
            let expected_g = f64::from_bits(g_bits);
            let expected_psd = f64::from_bits(psd_bits);
            let (current, conductance) = diode_current_at_temperature(v, &model, 300.15);
            let (current_repeat, conductance_repeat) =
                diode_current_at_temperature(v, &model, 300.15);
            assert_eq!(
                current.to_bits(),
                current_repeat.to_bits(),
                "current determinism at {v}"
            );
            assert_eq!(
                conductance.to_bits(),
                conductance_repeat.to_bits(),
                "conductance determinism at {v}"
            );
            close(current, expected_i, &format!("current at {v}"));
            close(conductance, expected_g, &format!("conductance at {v}"));
            let psd = crate::noise::diode_noise_psd(current, conductance, 300.15);
            let psd_repeat = crate::noise::diode_noise_psd(current, conductance, 300.15);
            assert_eq!(
                psd.to_bits(),
                psd_repeat.to_bits(),
                "psd determinism at {v}"
            );
            close(psd, expected_psd, &format!("noise psd at {v}"));
        }
        // Extreme voltages stay finite on the legacy path too.
        for v in [-1000.0, -5.0, 5.0] {
            let (current, conductance) = diode_current_at_temperature(v, &model, 300.15);
            assert!(
                current.is_finite() && conductance.is_finite(),
                "finite at {v}"
            );
        }
    }

    #[test]
    fn newton_failure_at_transient_time_includes_time_and_worst_node() {
        let mut singular = Circuit::new();
        let bad = singular.node("bad_node");
        let ground = singular.ground();
        singular.voltage_source("V1", bad, ground, 1.0);
        singular.voltage_source("V2", bad, ground, 2.0);
        let err = singular
            .newton_with_accuracy(
                vec![0.0; singular.unknowns()],
                Some(1.5e-9),
                1.0,
                crate::GMIN,
                crate::AccuracyMode::Moderate,
                None,
                |_, _| Ok(()),
            )
            .solution
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("singular MNA matrix")
                && err.contains("at t = 1.5e-9 s")
                && err.contains("worst node: 'bad_node'"),
            "{err}"
        );

        let mut nonconv = Circuit::new();
        let node = nonconv.node("stiff_node");
        let ground = nonconv.ground();
        nonconv.current_source("I1", node, ground, 1.0);
        nonconv.diode("D1", ground, node, DiodeModel::default());
        let attempt = nonconv.newton_with_accuracy(
            vec![-50.0],
            Some(2.5e-9),
            1.0,
            0.0,
            crate::AccuracyMode::Liberal,
            None,
            |_, _| Ok(()),
        );
        if let Err(err) = attempt.solution {
            let msg = err.to_string();
            assert!(
                msg.contains("at t = 2.5e-9 s") && msg.contains("worst node: 'stiff_node'"),
                "{msg}"
            );
        }
    }
}
