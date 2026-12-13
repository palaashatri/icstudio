//! Periodic steady state (PSS) of a driven circuit by shooting.
//!
//! [`Circuit::periodic_steady_state`] finds the initial state `y` of one
//! stimulus period such that integrating the circuit over that period
//! returns to `y`: `Phi(y) = y`, where `Phi` is the period flow map. This is
//! the textbook shooting-Newton method from public numerical-methods
//! literature (clean-room: no proprietary formulation is used).
//!
//! ## Bounded scope
//!
//! Driven circuits only for [`Circuit::periodic_steady_state`]: a circuit
//! with no periodic source is rejected by name there; so are damped sines,
//! PWL sources, single-shot pulses, and Verilog-A elements (whose `idt`
//! committed state is not part of the shooting unknown `y`). The user period
//! must be an integer multiple of every source fundamental and of the fixed
//! time step, so the integration schedule inside one period is a fixed,
//! precomputed grid (with deterministic breakpoint subdivision) and never
//! adapts to the trajectory -- an adaptive step choice would make `Phi`
//! nonsmooth and break the finite-difference Jacobian. Each inner step is
//! one direct Newton solve (no gmin ladder); an inner failure aborts the
//! period evaluation.
//!
//! [`Circuit::periodic_steady_state_autonomous`] is the autonomous
//! (free-running oscillator) counterpart: the unknowns are `(y, T)` with
//! `T` the unknown period, and one extra phase-condition equation fixes
//! the phase that the period freedom would otherwise leave singular. The
//! step count `N` per period is fixed and `h = T / N` varies smoothly with
//! `T`. Circuits with periodic sources are rejected by name there (use the
//! driven entry), as are Verilog-A elements and PWL sources; a single-shot
//! pulse is allowed only as a seed perturbation that is already finished
//! before the shooting window starts. Acceptance is only ever via the full
//! weighted residual (including the phase equation) reaching one.
//!
//! The unknowns `y` are the full MNA vector in the engine's existing order
//! (node voltages excluding ground, then branch currents). The seed is the
//! operating point; `warmup_periods` Picard sweeps `y <- Phi(y)` run first
//! (with early stop on the same residual criterion), then shooting Newton
//! iterations with a finite-difference Jacobian `J_Phi - I` (dense solve),
//! refreshed every iteration, with backtracking that only accepts a trial
//! whose residual ratio decreases. Convergence is the weighted max ratio
//! `|Phi_i - y_i| / (tol_i + reltol * scale_i) <= 1`, with voltage scale
//! `max(|y|, |Phi|)` and branch-current scale also floored by the final
//! step's KCL row term scale ([`NewtonAttempt`]'s `branch_scales`).
//!
//! Accuracy asymmetry: PSS threads the caller's [`AccuracyMode`] explicitly
//! into every inner solve. The legacy fixed-step transient does not (it
//! keeps its historical default accuracy and gmin ladder, pinned
//! byte-identically); see `integrate_window` in `lib.rs`.

use std::collections::BTreeMap;

use crate::{
    AccuracyMode, Circuit, Element, SimError, Waveform, WindowNumerics, fixed_window_schedule,
    invalid,
    linalg::{Matrix, solve_real},
};

/// Options for [`Circuit::periodic_steady_state`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PssOptions {
    /// Stimulus period in seconds. Must be an integer multiple of every
    /// periodic source fundamental and of `time_step` (relative tolerance
    /// 1e-9).
    pub period: f64,
    /// Fixed integration step in seconds inside one period.
    pub time_step: f64,
    /// Cap on shooting Newton iterations (accepted updates). Warmup Picard
    /// sweeps are not counted here.
    pub max_shooting_iterations: usize,
    /// Cap on period-map evaluations (`Phi` calls: warmup sweeps, base
    /// evaluations, finite-difference columns, and backtracking trials all
    /// count).
    pub max_period_evaluations: usize,
    /// Picard warmup sweeps `y <- Phi(y)` before Newton iteration, with
    /// early stop when the residual criterion is already met.
    pub warmup_periods: usize,
}

impl Default for PssOptions {
    /// Defaults: `period = 1 ms` and `time_step = 10 us` are placeholders a
    /// caller normally overrides; `max_shooting_iterations = 25`,
    /// `max_period_evaluations = 1000`, `warmup_periods = 4`.
    fn default() -> Self {
        PssOptions {
            period: 1.0e-3,
            time_step: 1.0e-5,
            max_shooting_iterations: 25,
            max_period_evaluations: 1_000,
            warmup_periods: 4,
        }
    }
}

impl PssOptions {
    /// Validates the scalar options and returns the steps per period.
    fn validate(&self) -> Result<usize, SimError> {
        if !self.period.is_finite() || self.period <= 0.0 {
            return Err(invalid(format!(
                "PSS period must be finite and positive (seconds), got {:e}",
                self.period
            )));
        }
        if !self.time_step.is_finite() || self.time_step <= 0.0 {
            return Err(invalid(format!(
                "PSS time_step must be finite and positive (seconds), got {:e}",
                self.time_step
            )));
        }
        if self.max_shooting_iterations == 0 {
            return Err(invalid("PSS max_shooting_iterations must be positive"));
        }
        if self.max_period_evaluations == 0 {
            return Err(invalid("PSS max_period_evaluations must be positive"));
        }
        let ratio = self.period / self.time_step;
        let steps = ratio.round();
        if !steps.is_finite() || steps < 1.0 || steps > 10_000_000.0 {
            return Err(invalid(format!(
                "PSS period {:e} s with time_step {:e} s gives a steps-per-period \
                 count out of range (ratio {ratio:e})",
                self.period, self.time_step
            )));
        }
        if (ratio - steps).abs() > 1e-9 * ratio.abs().max(1.0) {
            return Err(invalid(format!(
                "PSS period {:e} s is not an integer multiple of time_step {:e} s \
                 (ratio {ratio:e}, relative tolerance 1e-9)",
                self.period, self.time_step
            )));
        }
        Ok(steps as usize)
    }
}

/// Options for [`Circuit::periodic_steady_state_autonomous`].
///
/// The caller supplies a first period guess only: the solved period is an
/// output (the returned [`PssSolution::period`]), and every period iterate
/// must stay within `[initial_period / 4, 4 * initial_period]` or the run
/// fails by name as diverged. The step count per period is fixed; the
/// integration step inside one period is `h = T / steps_per_period`, so the
/// schedule varies smoothly with the period iterate (the shooting window
/// contains no source breakpoints: see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutonomousPssOptions {
    /// First period guess in seconds (the seed trajectory spans several
    /// multiples of it, and the solved period is refined from there).
    pub initial_period: f64,
    /// Fixed number of integration steps per period. The step inside a
    /// period evaluation is `T / steps_per_period` for the current period
    /// iterate `T`.
    pub steps_per_period: usize,
    /// Cap on shooting Newton iterations (accepted updates). Warmup Picard
    /// sweeps are not counted here.
    pub max_shooting_iterations: usize,
    /// Cap on period-map evaluations (`Phi_T` calls: warmup sweeps, base
    /// evaluations, finite-difference columns, and backtracking trials all
    /// count). The seed trajectory is not a period-map evaluation and is
    /// capped separately (see [`AutonomousPssOptions::validate`]).
    pub max_period_evaluations: usize,
    /// Picard warmup sweeps `y <- Phi_T(y)` at the seed period estimate
    /// before Newton iteration, with early stop on the full residual
    /// criterion (phase equation included). Zero skips the warmup.
    pub warmup_periods: usize,
}

impl Default for AutonomousPssOptions {
    /// Defaults: `initial_period = 1 ms` and `steps_per_period = 1000` are
    /// placeholders a caller normally overrides;
    /// `max_shooting_iterations = 25`, `max_period_evaluations = 1000`,
    /// `warmup_periods = 2`.
    fn default() -> Self {
        AutonomousPssOptions {
            initial_period: 1.0e-3,
            steps_per_period: 1_000,
            max_shooting_iterations: 25,
            max_period_evaluations: 1_000,
            warmup_periods: 2,
        }
    }
}

/// Seed-trajectory length in initial periods, and the hard cap on seed
/// integration steps. The seed spans
/// `min(AUTONOMOUS_SEED_PERIODS, AUTONOMOUS_MAX_SEED_STEPS /
/// steps_per_period)` initial periods (at least two, or validation fails):
/// long enough for a dissipative limit cycle to settle and for its period
/// to be re-estimated from settled crossings, bounded so a huge
/// `steps_per_period` cannot make the seed dominate the run.
const AUTONOMOUS_SEED_PERIODS: usize = 8;
const AUTONOMOUS_MAX_SEED_STEPS: usize = 200_000;

/// A settled seed segment is flat when its best peak-to-peak nodal swing is
/// at most this many weighted tolerances: below that the trajectory carries
/// no usable oscillation at the requested accuracy.
const AUTONOMOUS_FLAT_FACTOR: f64 = 100.0;

impl AutonomousPssOptions {
    /// Validates the scalar options. The seed step cap needs at least two
    /// initial periods of seed trajectory, so `steps_per_period` above
    /// half the cap is rejected by name.
    fn validate(&self) -> Result<(), SimError> {
        if !self.initial_period.is_finite() || self.initial_period <= 0.0 {
            return Err(invalid(format!(
                "autonomous PSS initial_period must be finite and positive \
                 (seconds), got {:e}",
                self.initial_period
            )));
        }
        if self.steps_per_period < 2 {
            return Err(invalid(format!(
                "autonomous PSS steps_per_period must be at least 2, got {}",
                self.steps_per_period
            )));
        }
        if self.max_shooting_iterations == 0 {
            return Err(invalid(
                "autonomous PSS max_shooting_iterations must be positive",
            ));
        }
        if self.max_period_evaluations == 0 {
            return Err(invalid(
                "autonomous PSS max_period_evaluations must be positive",
            ));
        }
        if self.steps_per_period > AUTONOMOUS_MAX_SEED_STEPS / 2 {
            return Err(invalid(format!(
                "autonomous PSS steps_per_period {} exceeds the seed step cap \
                 ({AUTONOMOUS_MAX_SEED_STEPS} steps for at least 2 seeded \
                 periods); reduce steps_per_period",
                self.steps_per_period
            )));
        }
        Ok(())
    }

    /// Number of initial periods the seed trajectory spans (see
    /// [`AUTONOMOUS_SEED_PERIODS`]).
    fn seed_periods(&self) -> usize {
        AUTONOMOUS_SEED_PERIODS.min(AUTONOMOUS_MAX_SEED_STEPS / self.steps_per_period)
    }
}

/// Result of a converged periodic-steady-state run.
///
/// `times` are phase-relative (`tau` in `[0, period]`, starting at the phase
/// time: `t_phase = max(delay)` over the periodic sources for driven PSS,
/// the seed-trajectory crossing time for autonomous PSS, whose `period` is
/// then the *solved* period) and `traces` has one entry per node (ground
/// included as all-zero), exactly like [`crate::TransientSolution`]; the
/// samples are the accepted final period evaluation, so the first and last
/// samples are the converged periodic pair. `shooting_iterations` counts
/// accepted shooting Newton updates (warmup Picard sweeps excluded),
/// `period_evaluations` counts every period-map evaluation spent,
/// `newton_iterations` counts inner Newton iterations across all of them
/// (plus the autonomous seed trajectory's), and `residual_ratio` is the
/// final weighted max ratio -- for autonomous PSS including the phase
/// equation -- (at most one on success).
#[derive(Debug, Clone, PartialEq)]
pub struct PssSolution {
    pub times: Vec<f64>,
    pub traces: BTreeMap<String, Vec<f64>>,
    pub period: f64,
    pub phase_time: f64,
    pub shooting_iterations: usize,
    pub period_evaluations: usize,
    pub newton_iterations: usize,
    pub residual_ratio: f64,
}

impl PssSolution {
    /// One node's waveform over the phase-relative period axis.
    pub fn trace(&self, node: &str) -> Result<&[f64], SimError> {
        self.traces
            .get(node)
            .map(Vec::as_slice)
            .ok_or_else(|| invalid(format!("unknown node '{node}'")))
    }
}

/// The settled seed candidate for autonomous PSS: a full unknown vector on
/// (near) the limit cycle at an upward crossing of the phase component,
/// the crossing's absolute time, and the period estimate from settled
/// crossing intervals.
struct AutonomousSeed {
    state: Vec<f64>,
    phase_time: f64,
    period_estimate: f64,
    /// Phase component index into the unknown vector (a node voltage).
    component: usize,
    /// Crossing value fixed by the phase condition.
    level: f64,
    newton_iterations: usize,
}

/// One periodic source's fundamental period and delay, from period
/// detection.
struct PeriodicSource {
    name: String,
    fundamental: f64,
    delay: f64,
}

/// One evaluation of the period flow map `Phi`.
struct PeriodEvaluation {
    x_end: Vec<f64>,
    branch_scales: Vec<f64>,
    newton_iterations: usize,
    times: Vec<f64>,
    traces: BTreeMap<String, Vec<f64>>,
}

impl Circuit {
    /// Periodic steady state (PSS) by shooting Newton iteration.
    ///
    /// Finds `y` with `Phi(y) = y` over one user period starting at the
    /// phase time (the maximum delay over the periodic sources, `0` when
    /// none carries a delay), seeded from the operating point under
    /// `accuracy`. See the module documentation for the bounded scope, the
    /// period-detection rejections, and the convergence criterion.
    pub fn periodic_steady_state(
        &self,
        options: &PssOptions,
        accuracy: AccuracyMode,
    ) -> Result<PssSolution, SimError> {
        let steps_per_period = options.validate()?;
        let sources = self.pss_periodic_sources()?;
        // The user period must be a common integer multiple of every source
        // fundamental (relative tolerance 1e-9); the error lists the sources.
        let mut offending: Vec<&PeriodicSource> = Vec::new();
        for source in &sources {
            let ratio = options.period / source.fundamental;
            let nearest = ratio.round();
            if !ratio.is_finite()
                || nearest < 1.0
                || (ratio - nearest).abs() > 1e-9 * ratio.abs().max(1.0)
            {
                offending.push(source);
            }
        }
        if !offending.is_empty() {
            let listing = sources
                .iter()
                .map(|source| {
                    format!(
                        "'{}' (fundamental {:e} s, ratio {:e})",
                        source.name,
                        source.fundamental,
                        options.period / source.fundamental
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            let offenders = offending
                .iter()
                .map(|source| source.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            return Err(invalid(format!(
                "PSS period {:e} s is not an integer multiple of every periodic \
                 source fundamental (offending source(s): {offenders}; periodic \
                 sources: {listing})",
                options.period
            )));
        }
        let t_phase = sources
            .iter()
            .map(|source| source.delay)
            .fold(0.0f64, f64::max);

        // Fixed schedule over one period from the phase time: output grid
        // `t_phase + i * time_step`, deterministically subdivided at source
        // breakpoints in `(t_phase, t_phase + period]`.
        let breakpoints = self.source_breakpoints_until(t_phase + options.period);
        let output_times: Vec<f64> = (1..=steps_per_period)
            .map(|step| t_phase + step as f64 * options.time_step)
            .collect();
        let schedule = fixed_window_schedule(t_phase, &output_times, &breakpoints);

        // Seed: the operating point (sources at their `t = 0` values).
        let seed = self
            .operating_point_with_accuracy(accuracy)
            .map_err(|failure| failure.error)?
            .solution
            .x();

        let settings = accuracy.settings();
        let voltage_unknowns = self.node_names().len() - 1;
        let mut y = seed;
        let mut period_evaluations = 0usize;
        let mut newton_iterations = 0usize;
        let mut best_ratio = f64::INFINITY;

        // Warmup Picard sweeps, with early stop on the residual criterion.
        for _ in 0..options.warmup_periods {
            if period_evaluations >= options.max_period_evaluations {
                return Err(pss_budget_error(options, 0, period_evaluations, best_ratio));
            }
            let evaluation = self.pss_period_evaluation(&y, &schedule, t_phase, accuracy, true)?;
            period_evaluations += 1;
            newton_iterations += evaluation.newton_iterations;
            let ratio = pss_residual_ratio(
                &y,
                &evaluation.x_end,
                &evaluation.branch_scales,
                voltage_unknowns,
                &settings,
            );
            best_ratio = best_ratio.min(ratio);
            if ratio <= 1.0 {
                return Ok(pss_solution(
                    evaluation,
                    options.period,
                    t_phase,
                    0,
                    period_evaluations,
                    newton_iterations,
                    ratio,
                ));
            }
            y = evaluation.x_end;
        }

        // Shooting Newton with a finite-difference Jacobian, refreshed every
        // iteration, and backtracking on the residual ratio.
        let mut shooting_iterations = 0usize;
        loop {
            if period_evaluations >= options.max_period_evaluations {
                return Err(pss_budget_error(
                    options,
                    shooting_iterations,
                    period_evaluations,
                    best_ratio,
                ));
            }
            let base = self.pss_period_evaluation(&y, &schedule, t_phase, accuracy, true)?;
            period_evaluations += 1;
            newton_iterations += base.newton_iterations;
            let ratio = pss_residual_ratio(
                &y,
                &base.x_end,
                &base.branch_scales,
                voltage_unknowns,
                &settings,
            );
            best_ratio = best_ratio.min(ratio);
            if ratio <= 1.0 {
                return Ok(pss_solution(
                    base,
                    options.period,
                    t_phase,
                    shooting_iterations,
                    period_evaluations,
                    newton_iterations,
                    ratio,
                ));
            }
            if shooting_iterations >= options.max_shooting_iterations {
                return Err(pss_budget_error(
                    options,
                    shooting_iterations,
                    period_evaluations,
                    best_ratio,
                ));
            }

            // Finite-difference Jacobian of Phi at y (forward differences).
            let size = y.len();
            let mut jac_phi = Matrix::zeros(size);
            for column in 0..size {
                if period_evaluations >= options.max_period_evaluations {
                    return Err(pss_budget_error(
                        options,
                        shooting_iterations,
                        period_evaluations,
                        best_ratio,
                    ));
                }
                let tol = if column < voltage_unknowns {
                    settings.vntol
                } else {
                    settings.abstol
                };
                // Characteristic scale at which the absolute tolerance and
                // the relative term balance is `tol / reltol`; flooring the
                // perturbation scale there (and at `tol` itself) keeps the
                // difference above the inner Newton noise floor for unknowns
                // sitting near zero.
                let floor_scale = (tol / settings.reltol).max(tol);
                let eps = f64::EPSILON.sqrt() * y[column].abs().max(floor_scale);
                let mut y_perturbed = y.clone();
                y_perturbed[column] += eps;
                let perturbed =
                    self.pss_period_evaluation(&y_perturbed, &schedule, t_phase, accuracy, false)?;
                period_evaluations += 1;
                newton_iterations += perturbed.newton_iterations;
                for row in 0..size {
                    jac_phi.set(row, column, (perturbed.x_end[row] - base.x_end[row]) / eps);
                }
            }
            // Newton system `(J_Phi - I) step = Phi(y) - y`; the update is
            // `y - lambda * step`.
            let mut system = jac_phi;
            for index in 0..size {
                let diagonal = system.get(index, index);
                system.set(index, index, diagonal - 1.0);
            }
            let residual: Vec<f64> = base
                .x_end
                .iter()
                .zip(y.iter())
                .map(|(phi, yi)| phi - yi)
                .collect();
            let step = match solve_real(&system, &residual) {
                Ok(step) => step,
                Err(message) => {
                    return Err(invalid(format!(
                        "PSS shooting Newton Jacobian is singular after \
                         shooting_iterations = {shooting_iterations}, \
                         period_evaluations = {period_evaluations}, best \
                         residual_ratio = {best_ratio:e}: {message}"
                    )));
                }
            };

            // Backtracking: halve lambda until the residual ratio strictly
            // decreases; only then is the step accepted.
            let mut lambda = 1.0f64;
            let mut accepted = false;
            for _ in 0..=20 {
                if period_evaluations >= options.max_period_evaluations {
                    return Err(pss_budget_error(
                        options,
                        shooting_iterations,
                        period_evaluations,
                        best_ratio,
                    ));
                }
                let y_trial: Vec<f64> = y
                    .iter()
                    .zip(step.iter())
                    .map(|(yi, step_i)| yi - lambda * step_i)
                    .collect();
                if y_trial.iter().any(|value| !value.is_finite()) {
                    lambda *= 0.5;
                    continue;
                }
                let trial =
                    self.pss_period_evaluation(&y_trial, &schedule, t_phase, accuracy, true)?;
                period_evaluations += 1;
                newton_iterations += trial.newton_iterations;
                let trial_ratio = pss_residual_ratio(
                    &y_trial,
                    &trial.x_end,
                    &trial.branch_scales,
                    voltage_unknowns,
                    &settings,
                );
                best_ratio = best_ratio.min(trial_ratio);
                if trial_ratio < ratio {
                    shooting_iterations += 1;
                    if trial_ratio <= 1.0 {
                        // The accepted trial evaluation is the final one:
                        // return its traces.
                        return Ok(pss_solution(
                            trial,
                            options.period,
                            t_phase,
                            shooting_iterations,
                            period_evaluations,
                            newton_iterations,
                            trial_ratio,
                        ));
                    }
                    y = y_trial;
                    accepted = true;
                    break;
                }
                lambda *= 0.5;
            }
            if !accepted {
                return Err(invalid(format!(
                    "PSS shooting Newton line search did not converge: no \
                     backtracked step decreased the residual after \
                     shooting_iterations = {shooting_iterations}, \
                     period_evaluations = {period_evaluations}, best \
                     residual_ratio = {best_ratio:e} (max_shooting_iterations \
                     = {}, max_period_evaluations = {})",
                    options.max_shooting_iterations, options.max_period_evaluations
                )));
            }
        }
    }

    /// Autonomous (free-running oscillator) periodic steady state by
    /// shooting Newton iteration over the unknowns `(y, T)`.
    ///
    /// Solves `Phi_T(y) - y = 0` (`n` equations) plus one phase condition
    /// `y_k = c0`, where `k` is the node-voltage component with the largest
    /// peak-to-peak variation over the settled half of a long seed
    /// transient and `c0` is its mid-swing level (the value at its upward
    /// crossings). The component is chosen among node voltages only:
    /// ground is identically zero, a rail node pinned by an ideal source
    /// has no variation to lock to, and branch currents are slaved to the
    /// voltages through the MNA constraints, so fixing a voltage fixes the
    /// phase without excluding any shooting freedom. Branch currents
    /// remain unknowns of `y` and follow the voltages.
    ///
    /// The seed is a long fixed-step transient from the operating point
    /// over several `initial_period`s (see [`AutonomousPssOptions`]),
    /// integrated with the historical robust step -- it only has to reach
    /// the cycle, so it need not be a smooth function of anything. The
    /// shooting map `Phi_T` itself uses one direct Newton solve per step
    /// on a fixed `N`-step grid (`h = T / N`, breakpoint-subdivided), so
    /// it is a deterministic smooth function of `(y, T)`: the shooting
    /// window starts after every allowed (single-shot) source has become
    /// constant, hence contains no source breakpoints at all.
    /// `warmup_periods` Picard sweeps at the seed period estimate run
    /// first (early stop on the full residual criterion, phase equation
    /// included), then FD-Newton over `(y, T)` with backtracking on that
    /// same full weighted residual. Acceptance is only via the full
    /// residual reaching one; the returned [`PssSolution::period`] is the
    /// solved period. A lossless oscillator has a whole family of orbits
    /// (one per amplitude) satisfying the equations, so its Jacobian is
    /// singular along the family and the run fails by name (singular,
    /// diverged, line-search, or budget) rather than converging -- no
    /// special case is made for it.
    pub fn periodic_steady_state_autonomous(
        &self,
        options: &AutonomousPssOptions,
        accuracy: AccuracyMode,
    ) -> Result<PssSolution, SimError> {
        options.validate()?;
        self.autonomous_source_check()?;
        let seed = self.autonomous_seed(options, accuracy)?;
        let settings = accuracy.settings();
        let voltage_unknowns = self.node_names().len() - 1;
        let size = seed.state.len();
        let mut y = seed.state;
        let mut period = seed.period_estimate;
        let mut period_evaluations = 0usize;
        let mut newton_iterations = seed.newton_iterations;
        let mut best_ratio = f64::INFINITY;

        autonomous_period_bounds(
            period,
            options.initial_period,
            0,
            period_evaluations,
            best_ratio,
        )?;

        // Warmup Picard sweeps at the seed period, with early stop on the
        // full criterion. A dissipative seed trajectory is already near
        // the cycle, so these sweeps only polish the amplitude; any phase
        // drift they introduce is removed by the Newton phase equation.
        for _ in 0..options.warmup_periods {
            if period_evaluations >= options.max_period_evaluations {
                return Err(autonomous_budget_error(
                    options,
                    0,
                    period_evaluations,
                    best_ratio,
                ));
            }
            let evaluation = self.autonomous_period_evaluation(
                &y,
                seed.phase_time,
                period,
                options.steps_per_period,
                accuracy,
                true,
            )?;
            period_evaluations += 1;
            newton_iterations += evaluation.newton_iterations;
            let ratio = autonomous_residual_ratio(
                &y,
                &evaluation,
                seed.component,
                seed.level,
                voltage_unknowns,
                &settings,
            );
            best_ratio = best_ratio.min(ratio);
            if ratio <= 1.0 {
                return Ok(pss_solution(
                    evaluation,
                    period,
                    seed.phase_time,
                    0,
                    period_evaluations,
                    newton_iterations,
                    ratio,
                ));
            }
            y = evaluation.x_end;
        }

        // Shooting Newton over (y, T) with a finite-difference Jacobian,
        // refreshed every iteration, and backtracking on the full
        // (phase-inclusive) residual ratio.
        let mut shooting_iterations = 0usize;
        loop {
            if period_evaluations >= options.max_period_evaluations {
                return Err(autonomous_budget_error(
                    options,
                    shooting_iterations,
                    period_evaluations,
                    best_ratio,
                ));
            }
            let base = self.autonomous_period_evaluation(
                &y,
                seed.phase_time,
                period,
                options.steps_per_period,
                accuracy,
                true,
            )?;
            period_evaluations += 1;
            newton_iterations += base.newton_iterations;
            let ratio = autonomous_residual_ratio(
                &y,
                &base,
                seed.component,
                seed.level,
                voltage_unknowns,
                &settings,
            );
            best_ratio = best_ratio.min(ratio);
            if ratio <= 1.0 {
                return Ok(pss_solution(
                    base,
                    period,
                    seed.phase_time,
                    shooting_iterations,
                    period_evaluations,
                    newton_iterations,
                    ratio,
                ));
            }
            if shooting_iterations >= options.max_shooting_iterations {
                return Err(autonomous_budget_error(
                    options,
                    shooting_iterations,
                    period_evaluations,
                    best_ratio,
                ));
            }

            // Finite-difference Jacobian of the full residual over (y, T):
            // forward differences in y at the current T (same perturbation
            // scale as driven PSS), then one forward difference in T.
            let system_size = size + 1;
            let mut jac = Matrix::zeros(system_size);
            for column in 0..size {
                if period_evaluations >= options.max_period_evaluations {
                    return Err(autonomous_budget_error(
                        options,
                        shooting_iterations,
                        period_evaluations,
                        best_ratio,
                    ));
                }
                let tol = if column < voltage_unknowns {
                    settings.vntol
                } else {
                    settings.abstol
                };
                let floor_scale = (tol / settings.reltol).max(tol);
                let eps = f64::EPSILON.sqrt() * y[column].abs().max(floor_scale);
                let mut y_perturbed = y.clone();
                y_perturbed[column] += eps;
                let perturbed = self.autonomous_period_evaluation(
                    &y_perturbed,
                    seed.phase_time,
                    period,
                    options.steps_per_period,
                    accuracy,
                    false,
                )?;
                period_evaluations += 1;
                newton_iterations += perturbed.newton_iterations;
                for row in 0..size {
                    jac.set(row, column, (perturbed.x_end[row] - base.x_end[row]) / eps);
                }
            }
            if period_evaluations >= options.max_period_evaluations {
                return Err(autonomous_budget_error(
                    options,
                    shooting_iterations,
                    period_evaluations,
                    best_ratio,
                ));
            }
            let eps_period = f64::EPSILON.sqrt() * period;
            let perturbed_period = self.autonomous_period_evaluation(
                &y,
                seed.phase_time,
                period + eps_period,
                options.steps_per_period,
                accuracy,
                false,
            )?;
            period_evaluations += 1;
            newton_iterations += perturbed_period.newton_iterations;
            for row in 0..size {
                jac.set(
                    row,
                    size,
                    (perturbed_period.x_end[row] - base.x_end[row]) / eps_period,
                );
            }
            // Residual Jacobian: `J_Phi - I` over y, the T column as
            // computed, and the phase row `e_k^T` (independent of T).
            for index in 0..size {
                let diagonal = jac.get(index, index);
                jac.set(index, index, diagonal - 1.0);
            }
            jac.set(size, seed.component, 1.0);
            let mut residual: Vec<f64> = base
                .x_end
                .iter()
                .zip(y.iter())
                .map(|(phi, yi)| phi - yi)
                .collect();
            residual.push(y[seed.component] - seed.level);
            let step = match solve_real(&jac, &residual) {
                Ok(step) => step,
                Err(message) => {
                    return Err(invalid(format!(
                        "autonomous PSS shooting Jacobian is singular after \
                         shooting_iterations = {shooting_iterations}, \
                         period_evaluations = {period_evaluations}, best \
                         residual_ratio = {best_ratio:e}: {message}"
                    )));
                }
            };
            if step.iter().any(|value| !value.is_finite()) {
                return Err(invalid(format!(
                    "autonomous PSS shooting Jacobian is singular: Newton \
                     step is non-finite after shooting_iterations = \
                     {shooting_iterations}, period_evaluations = \
                     {period_evaluations}, best residual_ratio = {best_ratio:e}"
                )));
            }

            // Backtracking: halve lambda until the full residual ratio
            // strictly decreases; only then is the step accepted. A period
            // iterate outside the sane bounds is a named divergence, not a
            // backtrackable trial (the map is not even defined sensibly
            // there).
            let mut lambda = 1.0f64;
            let mut accepted = false;
            for _ in 0..=20 {
                if period_evaluations >= options.max_period_evaluations {
                    return Err(autonomous_budget_error(
                        options,
                        shooting_iterations,
                        period_evaluations,
                        best_ratio,
                    ));
                }
                let y_trial: Vec<f64> = y
                    .iter()
                    .zip(step.iter())
                    .map(|(yi, step_i)| yi - lambda * step_i)
                    .collect();
                let period_trial = period - lambda * step[size];
                autonomous_period_bounds(
                    period_trial,
                    options.initial_period,
                    shooting_iterations,
                    period_evaluations,
                    best_ratio,
                )?;
                if y_trial.iter().any(|value| !value.is_finite()) {
                    lambda *= 0.5;
                    continue;
                }
                let trial = self.autonomous_period_evaluation(
                    &y_trial,
                    seed.phase_time,
                    period_trial,
                    options.steps_per_period,
                    accuracy,
                    true,
                )?;
                period_evaluations += 1;
                newton_iterations += trial.newton_iterations;
                let trial_ratio = autonomous_residual_ratio(
                    &y_trial,
                    &trial,
                    seed.component,
                    seed.level,
                    voltage_unknowns,
                    &settings,
                );
                best_ratio = best_ratio.min(trial_ratio);
                if trial_ratio < ratio {
                    shooting_iterations += 1;
                    if trial_ratio <= 1.0 {
                        return Ok(pss_solution(
                            trial,
                            period_trial,
                            seed.phase_time,
                            shooting_iterations,
                            period_evaluations,
                            newton_iterations,
                            trial_ratio,
                        ));
                    }
                    y = y_trial;
                    period = period_trial;
                    accepted = true;
                    break;
                }
                lambda *= 0.5;
            }
            if !accepted {
                return Err(invalid(format!(
                    "autonomous PSS shooting Newton line search did not \
                     converge: no backtracked step decreased the residual \
                     after shooting_iterations = {shooting_iterations}, \
                     period_evaluations = {period_evaluations}, best \
                     residual_ratio = {best_ratio:e} \
                     (max_shooting_iterations = {}, max_period_evaluations \
                     = {})",
                    options.max_shooting_iterations, options.max_period_evaluations
                )));
            }
        }
    }

    /// Named rejections for autonomous PSS before any seed work: periodic
    /// sources belong to the driven entry, Verilog-A committed state is
    /// outside the shooting unknown, and a PWL source varies in time over
    /// any window. A single-shot pulse (non-positive period) is allowed:
    /// it can only perturb the seed transient, and the seed candidate
    /// check verifies it is finished before the shooting window starts.
    fn autonomous_source_check(&self) -> Result<(), SimError> {
        for element in self.elements() {
            match element {
                Element::VerilogA { name, .. } => {
                    return Err(invalid(format!(
                        "autonomous PSS does not support Verilog-A element \
                         '{name}': its idt committed state is not part of \
                         the shooting unknown vector"
                    )));
                }
                Element::VoltageSource { name, waveform, .. }
                | Element::CurrentSource { name, waveform, .. } => {
                    let Some(waveform) = waveform else {
                        continue;
                    };
                    match waveform {
                        Waveform::Sine { damping, .. } => {
                            let kind = if *damping == 0.0 {
                                "periodic sine"
                            } else {
                                "damped sine"
                            };
                            return Err(invalid(format!(
                                "autonomous PSS rejects circuit with \
                                 periodic source '{name}' ({kind}): use \
                                 driven PSS (Circuit::periodic_steady_state) \
                                 for circuits with periodic sources"
                            )));
                        }
                        Waveform::Pulse { period, .. } => {
                            if *period > 0.0 {
                                return Err(invalid(format!(
                                    "autonomous PSS rejects circuit with \
                                     periodic source '{name}' (pulse with \
                                     period {period:e} s): use driven PSS \
                                     (Circuit::periodic_steady_state) for \
                                     circuits with periodic sources"
                                )));
                            }
                        }
                        Waveform::Pwl { .. } => {
                            return Err(invalid(format!(
                                "autonomous PSS does not support PWL source \
                                 '{name}': a time-varying pwl waveform is \
                                 not autonomous over a shooting window"
                            )));
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The long seed transient and the settled crossing candidate derived
    /// from it. See [`Circuit::periodic_steady_state_autonomous`] for the
    /// component/level rule; the candidate state is the linearly
    /// interpolated full unknown vector at the latest upward crossing of
    /// the level in the settled half of the seed (its phase component is
    /// then set to the level exactly), and the period estimate is the mean
    /// interval between settled upward crossings (the user
    /// `initial_period` when only one crossing is available).
    fn autonomous_seed(
        &self,
        options: &AutonomousPssOptions,
        accuracy: AccuracyMode,
    ) -> Result<AutonomousSeed, SimError> {
        let settings = accuracy.settings();
        let voltage_unknowns = self.node_names().len() - 1;
        if voltage_unknowns == 0 {
            return Err(invalid(
                "autonomous PSS has no limit-cycle candidate: the circuit \
                 has no non-ground node voltage to phase-lock",
            ));
        }
        let seed_periods = options.seed_periods();
        let seed_steps = seed_periods * options.steps_per_period;
        let h_seed = options.initial_period / options.steps_per_period as f64;
        let seed_stop = seed_periods as f64 * options.initial_period;
        let operating = self
            .operating_point_with_accuracy(accuracy)
            .map_err(|failure| failure.error)?
            .solution
            .x();
        // Historical robust integration for the seed only (the fixed-step
        // transient path): reaching the cycle is all that is asked of it.
        let breakpoints = self.source_breakpoints_until(seed_stop);
        let mut output_times: Vec<f64> =
            (1..=seed_steps).map(|step| step as f64 * h_seed).collect();
        if let Some(last) = output_times.last_mut() {
            *last = seed_stop;
        }
        let schedule = fixed_window_schedule(0.0, &output_times, &breakpoints);
        let committed_start = vec![None; self.elements().len()];
        let mut times: Vec<f64> = vec![0.0];
        let mut states: Vec<Vec<f64>> = vec![operating.clone()];
        let outcome = self.integrate_window(
            &operating,
            &committed_start,
            &schedule,
            accuracy,
            WindowNumerics::LegacyRobust,
            |target, x| {
                times.push(target);
                states.push(x.to_vec());
            },
        )?;

        // Settled half: component ranges and crossings are read there, so
        // an initial transient (or a decay that has already died out) does
        // not masquerade as the cycle.
        let settled_start = seed_stop * 0.5;
        let settled: Vec<usize> = times
            .iter()
            .enumerate()
            .filter(|(_, time)| **time >= settled_start)
            .map(|(index, _)| index)
            .collect();
        let mut mins = vec![f64::INFINITY; voltage_unknowns];
        let mut maxs = vec![f64::NEG_INFINITY; voltage_unknowns];
        for &index in &settled {
            for ((value, min), max) in states[index][..voltage_unknowns]
                .iter()
                .zip(mins.iter_mut())
                .zip(maxs.iter_mut())
            {
                *min = min.min(*value);
                *max = max.max(*value);
            }
        }
        let mut component = 0usize;
        let mut best_span = f64::NEG_INFINITY;
        let mut best_min = 0.0f64;
        let mut best_max = 0.0f64;
        for (candidate, (&min, &max)) in mins.iter().zip(maxs.iter()).enumerate() {
            if max - min > best_span {
                component = candidate;
                best_span = max - min;
                best_min = min;
                best_max = max;
            }
        }
        let scale = best_min.abs().max(best_max.abs());
        let flat_bound = AUTONOMOUS_FLAT_FACTOR * (settings.vntol + settings.reltol * scale);
        if best_span.partial_cmp(&flat_bound) != Some(std::cmp::Ordering::Greater) {
            return Err(invalid(format!(
                "autonomous PSS has no limit-cycle candidate: seed \
                 trajectory is flat on every node voltage in its settled \
                 half (largest peak-to-peak swing {best_span:e} on node \
                 '{}' is within {AUTONOMOUS_FLAT_FACTOR} weighted \
                 tolerances {flat_bound:e}); the circuit decays to a \
                 fixed point instead of oscillating",
                self.node_names()[component + 1]
            )));
        }
        let level = 0.5 * (best_min + best_max);

        // Upward crossings of the level in the settled half, by the same
        // linear interpolation as the ring-oscillator period estimate.
        let mut crossings: Vec<(f64, usize, f64)> = Vec::new();
        for index in 1..states.len() {
            if times[index - 1] < settled_start {
                continue;
            }
            let before = states[index - 1][component];
            let after = states[index][component];
            if before < level && after >= level {
                let span = after - before;
                let fraction = if span > 0.0 {
                    (level - before) / span
                } else {
                    0.0
                };
                crossings.push((
                    times[index - 1] + fraction * (times[index] - times[index - 1]),
                    index,
                    fraction,
                ));
            }
        }
        let Some(&(crossing_time, upper, fraction)) = crossings.last() else {
            return Err(invalid(format!(
                "autonomous PSS has no limit-cycle candidate: no upward \
                 crossing of node '{}' at its settled mid-swing level \
                 {level:e} in the seed trajectory (no limit cycle found; \
                 the circuit is flat or decaying/non-oscillating)",
                self.node_names()[component + 1]
            )));
        };
        let period_estimate = if crossings.len() >= 2 {
            let intervals: Vec<f64> = crossings
                .windows(2)
                .map(|pair| pair[1].0 - pair[0].0)
                .collect();
            intervals.iter().sum::<f64>() / intervals.len() as f64
        } else {
            options.initial_period
        };

        // The shooting window must be autonomous for every period iterate:
        // no allowed source may still vary inside it. Only single-shot
        // pulses remain (everything else was rejected up front and DC
        // sources are constant), so this is a finished-kick check.
        let window_end = crossing_time + 4.0 * options.initial_period;
        for element in self.elements() {
            let (name, waveform) = match element {
                Element::VoltageSource { name, waveform, .. }
                | Element::CurrentSource { name, waveform, .. } => (name, waveform),
                _ => continue,
            };
            let Some(waveform) = waveform else {
                continue;
            };
            if let Some(breakpoint) = waveform
                .breakpoints_until(window_end)
                .into_iter()
                .find(|breakpoint| *breakpoint > crossing_time)
            {
                return Err(invalid(format!(
                    "autonomous PSS shooting window starting at \
                     t = {crossing_time:e} s is not autonomous: source \
                     '{name}' still varies (breakpoint at {breakpoint:e} \
                     s inside the maximum window); a time-varying source \
                     over the window belongs to driven PSS or transient, \
                     not autonomous PSS"
                )));
            }
        }

        let mut state: Vec<f64> = states[upper - 1]
            .iter()
            .zip(states[upper].iter())
            .map(|(before, after)| before + fraction * (after - before))
            .collect();
        state[component] = level;
        Ok(AutonomousSeed {
            state,
            phase_time: crossing_time,
            period_estimate,
            component,
            level,
            newton_iterations: outcome.iterations,
        })
    }

    /// Evaluates `Phi_T(y)` for autonomous PSS: `N` steps of `h = T / N`
    /// from the phase (crossing) time, deterministically subdivided at
    /// source breakpoints in `(t_phase, t_phase + T]`. The seed check
    /// guarantees no allowed source varies inside the window, so in
    /// practice the schedule is the plain `N`-step grid and the map is
    /// smooth in `(y, T)`; the subdivision is kept so the evaluation is
    /// the same fixed-window machinery the driven map uses. Phases in the
    /// emitted traces are relative to `t_phase`.
    fn autonomous_period_evaluation(
        &self,
        y: &[f64],
        t_phase: f64,
        period: f64,
        steps_per_period: usize,
        accuracy: AccuracyMode,
        emit: bool,
    ) -> Result<PeriodEvaluation, SimError> {
        let h = period / steps_per_period as f64;
        let mut output_times: Vec<f64> = (1..=steps_per_period)
            .map(|step| t_phase + step as f64 * h)
            .collect();
        if let Some(last) = output_times.last_mut() {
            *last = t_phase + period;
        }
        let breakpoints = self.source_breakpoints_until(t_phase + period);
        let schedule = fixed_window_schedule(t_phase, &output_times, &breakpoints);
        self.pss_period_evaluation(y, &schedule, t_phase, accuracy, emit)
    }

    /// Period detection over the circuit elements: the periodic sources and
    /// their fundamentals, or a named rejection. DC sources (`waveform:
    /// None`) are periodic for any period and contribute no fundamental; a
    /// sine is periodic iff its damping is zero and its frequency is finite
    /// and positive (fundamental `1/f`, valid from its delay); a pulse is
    /// periodic iff its period is finite and positive (fundamental the
    /// period, valid from its delay).
    fn pss_periodic_sources(&self) -> Result<Vec<PeriodicSource>, SimError> {
        let mut sources = Vec::new();
        for element in self.elements() {
            match element {
                Element::VerilogA { name, .. } => {
                    return Err(invalid(format!(
                        "PSS does not support Verilog-A element '{name}': its idt \
                         committed state is not part of the shooting unknown vector"
                    )));
                }
                Element::VoltageSource { name, waveform, .. }
                | Element::CurrentSource { name, waveform, .. } => {
                    let Some(waveform) = waveform else {
                        // Plain DC source: periodic for any period.
                        continue;
                    };
                    match waveform {
                        Waveform::Sine {
                            frequency,
                            delay,
                            damping,
                            ..
                        } => {
                            if *damping != 0.0 {
                                return Err(invalid(format!(
                                    "damped sine source '{name}' is not periodic \
                                     (nonzero or non-finite damping {damping:e}); PSS \
                                     supports only undamped sine sources"
                                )));
                            }
                            if !frequency.is_finite() || *frequency <= 0.0 {
                                return Err(invalid(format!(
                                    "sine source '{name}' is not periodic for PSS: its \
                                     frequency must be finite and positive, got {frequency:e}"
                                )));
                            }
                            if !delay.is_finite() || *delay < 0.0 {
                                return Err(invalid(format!(
                                    "sine source '{name}' delay must be finite and \
                                     non-negative for PSS, got {delay:e}"
                                )));
                            }
                            sources.push(PeriodicSource {
                                name: name.clone(),
                                fundamental: 1.0 / frequency,
                                delay: *delay,
                            });
                        }
                        Waveform::Pulse {
                            delay,
                            rise,
                            fall,
                            width,
                            period,
                            ..
                        } => {
                            if !period.is_finite() || *period <= 0.0 {
                                return Err(invalid(format!(
                                    "single-shot pulse source '{name}' is not periodic: \
                                     its pulse period must be finite and positive for \
                                     PSS, got {period:e}"
                                )));
                            }
                            if [(*delay), (*rise), (*fall), (*width)]
                                .iter()
                                .any(|t| !t.is_finite() || *t < 0.0)
                            {
                                return Err(invalid(format!(
                                    "pulse source '{name}' timings (delay, rise, fall, \
                                     width) must be finite and non-negative for PSS"
                                )));
                            }
                            sources.push(PeriodicSource {
                                name: name.clone(),
                                fundamental: *period,
                                delay: *delay,
                            });
                        }
                        Waveform::Pwl { .. } => {
                            return Err(invalid(format!(
                                "PSS does not support PWL source '{name}': a pwl \
                                 waveform is not periodic over a fixed period"
                            )));
                        }
                    }
                }
                _ => {}
            }
        }
        if sources.is_empty() {
            return Err(invalid(
                "no periodic source: autonomous PSS requires a period + phase \
                 condition, not supported",
            ));
        }
        Ok(sources)
    }

    /// Evaluates the period map `Phi(y)`: integrates the fixed schedule from
    /// the phase time with `y` as the starting unknown vector, one direct
    /// Newton solve per step. When `emit` is set, the phase-relative traces
    /// of the trajectory are collected. Verilog-A elements were rejected by
    /// period detection, so the committed dynamic state is the empty one
    /// throughout.
    fn pss_period_evaluation(
        &self,
        y: &[f64],
        schedule: &[crate::WindowStep],
        t_phase: f64,
        accuracy: AccuracyMode,
        emit: bool,
    ) -> Result<PeriodEvaluation, SimError> {
        let committed_start = vec![None; self.elements().len()];
        let mut times: Vec<f64> = Vec::new();
        let mut traces: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        if emit {
            times.push(0.0);
            for (index, name) in self.node_names().iter().enumerate() {
                let value = if index == 0 { 0.0 } else { y[index - 1] };
                traces.insert(name.clone(), vec![value]);
            }
        }
        let node_names = self.node_names().to_vec();
        let outcome = self.integrate_window(
            y,
            &committed_start,
            schedule,
            accuracy,
            WindowNumerics::Direct,
            |target, x| {
                if emit {
                    times.push(target - t_phase);
                    for (index, name) in node_names.iter().enumerate() {
                        let value = if index == 0 { 0.0 } else { x[index - 1] };
                        traces.get_mut(name).unwrap().push(value);
                    }
                }
            },
        )?;
        Ok(PeriodEvaluation {
            x_end: outcome.x,
            branch_scales: outcome.branch_scales,
            newton_iterations: outcome.iterations,
            times,
            traces,
        })
    }
}

/// Weighted max shooting residual ratio
/// `|Phi_i - y_i| / (tol_i + reltol * scale_i)` over every unknown, where
/// `tol_i` is `vntol` for a node voltage and `abstol` for a branch current,
/// the voltage scale is `max(|y_i|, |Phi_i|)`, and the branch scale also
/// includes the final step's KCL row term scale from `branch_scales`.
/// Convergence is a ratio at most one.
fn pss_residual_ratio(
    y: &[f64],
    phi: &[f64],
    branch_scales: &[f64],
    voltage_unknowns: usize,
    settings: &crate::AccuracySettings,
) -> f64 {
    let mut worst = 0.0f64;
    for index in 0..y.len() {
        let diff = (phi[index] - y[index]).abs();
        let (tol, scale) = if index < voltage_unknowns {
            (settings.vntol, y[index].abs().max(phi[index].abs()))
        } else {
            let branch_scale = branch_scales.get(index).copied().unwrap_or(0.0);
            (
                settings.abstol,
                y[index].abs().max(phi[index].abs()).max(branch_scale),
            )
        };
        let denominator = tol + settings.reltol * scale;
        // A non-finite denominator (scale overflow) fails the gate: a
        // finite diff over an infinite denominator would read 0.
        let ratio = if !diff.is_finite() || !denominator.is_finite() {
            f64::INFINITY
        } else if denominator > 0.0 {
            diff / denominator
        } else if diff == 0.0 {
            0.0
        } else {
            f64::INFINITY
        };
        worst = worst.max(ratio);
    }
    worst
}

/// The named budget-exhausted / did-not-converge PSS failure, listing the
/// shooting iterations, period evaluations, and best residual ratio seen.
fn pss_budget_error(
    options: &PssOptions,
    shooting_iterations: usize,
    period_evaluations: usize,
    best_ratio: f64,
) -> SimError {
    invalid(format!(
        "PSS shooting did not converge: budget exhausted after \
         period_evaluations = {period_evaluations} \
         (max_period_evaluations = {}), shooting_iterations = \
         {shooting_iterations} (max_shooting_iterations = {}), best \
         residual_ratio = {best_ratio:e}",
        options.max_period_evaluations, options.max_shooting_iterations
    ))
}

/// Weighted max autonomous shooting residual ratio: the driven criterion
/// over `Phi_T(y) - y` (branch scales from the evaluation's final step,
/// exactly as driven PSS) maximized with the phase-equation ratio
/// `|y_k - c0| / (vntol + reltol * max(|y_k|, |c0|))`. Convergence is a
/// ratio at most one -- phase equation included.
fn autonomous_residual_ratio(
    y: &[f64],
    evaluation: &PeriodEvaluation,
    component: usize,
    level: f64,
    voltage_unknowns: usize,
    settings: &crate::AccuracySettings,
) -> f64 {
    let base = pss_residual_ratio(
        y,
        &evaluation.x_end,
        &evaluation.branch_scales,
        voltage_unknowns,
        settings,
    );
    let phase_diff = (y[component] - level).abs();
    let denominator = settings.vntol + settings.reltol * y[component].abs().max(level.abs());
    // A non-finite denominator (scale overflow) fails the gate: a finite
    // phase diff over an infinite denominator would read 0.
    let phase_ratio = if !phase_diff.is_finite() || !denominator.is_finite() {
        f64::INFINITY
    } else if denominator > 0.0 {
        phase_diff / denominator
    } else if phase_diff == 0.0 {
        0.0
    } else {
        f64::INFINITY
    };
    base.max(phase_ratio)
}

/// A period iterate is sane only inside
/// `[initial_period / 4, 4 * initial_period]`; outside (or non-finite) the
/// run fails by name as diverged, with the counters spent so far.
fn autonomous_period_bounds(
    period: f64,
    initial_period: f64,
    shooting_iterations: usize,
    period_evaluations: usize,
    best_ratio: f64,
) -> Result<(), SimError> {
    let lower = initial_period * 0.25;
    let upper = initial_period * 4.0;
    if !period.is_finite() || period < lower || period > upper {
        return Err(invalid(format!(
            "autonomous PSS period iterate diverged: T = {period:e} s is \
             outside the sane bounds [{lower:e}, {upper:e}] s \
             (initial_period = {initial_period:e} s) after \
             shooting_iterations = {shooting_iterations}, \
             period_evaluations = {period_evaluations}, best \
             residual_ratio = {best_ratio:e}"
        )));
    }
    Ok(())
}

/// The named budget-exhausted / did-not-converge autonomous PSS failure,
/// listing the shooting iterations, period evaluations, and best
/// (phase-inclusive) residual ratio seen.
fn autonomous_budget_error(
    options: &AutonomousPssOptions,
    shooting_iterations: usize,
    period_evaluations: usize,
    best_ratio: f64,
) -> SimError {
    invalid(format!(
        "autonomous PSS shooting did not converge: budget exhausted after \
         period_evaluations = {period_evaluations} \
         (max_period_evaluations = {}), shooting_iterations = \
         {shooting_iterations} (max_shooting_iterations = {}), best \
         residual_ratio = {best_ratio:e}",
        options.max_period_evaluations, options.max_shooting_iterations
    ))
}

/// Assembles the solution returned on convergence from the accepted final
/// period evaluation.
fn pss_solution(
    evaluation: PeriodEvaluation,
    period: f64,
    phase_time: f64,
    shooting_iterations: usize,
    period_evaluations: usize,
    newton_iterations: usize,
    residual_ratio: f64,
) -> PssSolution {
    PssSolution {
        times: evaluation.times,
        traces: evaluation.traces,
        period,
        phase_time,
        shooting_iterations,
        period_evaluations,
        newton_iterations,
        residual_ratio,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn residual_ratios_fail_on_non_finite_denominator() {
        let settings = crate::AccuracyMode::Moderate.settings();
        // Branch unknown (index 1 >= voltage_unknowns 1) with an infinite
        // branch scale: a finite diff over an infinite denominator must
        // fail the gate, not read as a zero ratio.
        let ratio = pss_residual_ratio(
            &[0.0, 0.0],
            &[0.0, 1.0],
            &[0.0, f64::INFINITY],
            1,
            &settings,
        );
        assert_eq!(ratio, f64::INFINITY, "pss ratio {ratio:e}");
        // Finite paths are unchanged: identical iterates have ratio 0.
        assert_eq!(pss_residual_ratio(&[1.0], &[1.0], &[], 1, &settings), 0.0);
    }
}
