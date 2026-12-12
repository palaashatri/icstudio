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
//! Driven circuits only. A circuit with no periodic source is rejected by
//! name (autonomous PSS would need a period plus a phase condition, which
//! is not supported); so are damped sines, PWL sources, single-shot pulses,
//! and Verilog-A elements (whose `idt` committed state is not part of the
//! shooting unknown `y`). The user period must be an integer multiple of
//! every source fundamental and of the fixed time step, so the integration
//! schedule inside one period is a fixed, precomputed grid (with
//! deterministic breakpoint subdivision) and never adapts to the trajectory
//! -- an adaptive step choice would make `Phi` nonsmooth and break the
//! finite-difference Jacobian. Each inner step is one direct Newton solve
//! (no gmin ladder); an inner failure aborts the period evaluation.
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

/// Result of a converged periodic-steady-state run.
///
/// `times` are phase-relative (`tau` in `[0, period]`, starting at the phase
/// time `t_phase = max(delay)` over the periodic sources) and `traces` has
/// one entry per node (ground included as all-zero), exactly like
/// [`crate::TransientSolution`]; the samples are the accepted final period
/// evaluation, so the first and last samples are the converged periodic
/// pair. `shooting_iterations` counts accepted shooting Newton updates
/// (warmup Picard sweeps excluded), `period_evaluations` counts every
/// period-map evaluation spent, `newton_iterations` counts inner Newton
/// iterations across all of them, and `residual_ratio` is the final weighted
/// max ratio (at most one on success).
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
        let ratio = if !diff.is_finite() {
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
