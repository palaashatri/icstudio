//! Adaptive backward-Euler transient analysis with local-truncation-error
//! (LTE) step control.
//!
//! [`Circuit::transient_adaptive`] reuses the fixed-step engine's Newton solve
//! and backward-Euler companion stamps ([`Circuit::transient`]) and chooses the
//! step size per attempt:
//!
//! 1. Solve one step of size `h` exactly like the fixed-step analysis.
//! 2. Estimate the step's local truncation error from the second divided
//!    difference of the last three accepted solutions (derivation on
//!    [`Circuit::transient_adaptive`]).
//! 3. Reject and halve the step when the tolerance-scaled error exceeds one;
//!    accept otherwise and grow the step (at most by a factor of two) when the
//!    error is comfortably below one.
//!
//! Before each attempt the proposed step is clamped to land exactly on the
//! next source breakpoint (PWL kink or pulse edge, strictly after the
//! current time) when that shortens it, so a step never straddles a kink.
//! The clamp happens before the attempt and does not bypass error control:
//! a breakpoint-landing step is still rejected and halved by the LTE
//! controller (or on Newton failure) exactly like any other step.
//!
//! ## Bounded scope
//!
//! Backward Euler only: there is no trapezoidal or Gear (BDF2+) integration
//! order and no order switching. The controller is the usual heuristic
//! (safety factor 0.9, growth cap 2, halving on rejection) and bounds the
//! *local* error of each step, not the global error of the run. The tolerances
//! are reference-engine settings, not foundry signoff data.

use std::collections::BTreeMap;

use crate::{
    AccuracyMode, Circuit, GMIN, SimError, TransientState, clamp_to_next_breakpoint, invalid,
};

/// Tolerances and bounds for [`Circuit::transient_adaptive`].
///
/// The error tolerances scale the per-step LTE estimate the same way the
/// Newton convergence check scales its step: a node voltage is normalized by
/// `vntol + reltol * |v|` and a branch current by `abstol + reltol * |i|`. A
/// step is rejected when the largest normalized error exceeds one and grown
/// when every unknown stays below half.
///
/// `min_step` and `max_step` bound the step the controller may pick
/// (`max_step` may be infinite), and `max_steps` bounds the number of
/// attempted steps (accepted plus rejected).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdaptiveOptions {
    /// Relative tolerance on every unknown.
    pub reltol: f64,
    /// Absolute tolerance on node voltages (V).
    pub vntol: f64,
    /// Absolute tolerance on branch currents (A).
    pub abstol: f64,
    /// Smallest step the controller may choose (s).
    pub min_step: f64,
    /// Largest step the controller may choose (s); may be infinite.
    pub max_step: f64,
    /// Cap on attempted steps (accepted plus rejected).
    pub max_steps: usize,
}

impl Default for AdaptiveOptions {
    fn default() -> Self {
        AdaptiveOptions {
            reltol: 1e-3,
            vntol: 1e-6,
            abstol: 1e-9,
            min_step: 1e-15,
            max_step: f64::INFINITY,
            max_steps: 1_000_000,
        }
    }
}

impl AdaptiveOptions {
    fn validate(&self, initial_step: f64, stop_time: f64) -> Result<(), SimError> {
        if !initial_step.is_finite() || initial_step <= 0.0 {
            return Err(invalid(
                "adaptive transient initial step must be positive and finite",
            ));
        }
        if !stop_time.is_finite() || stop_time <= 0.0 {
            return Err(invalid(
                "adaptive transient stop time must be positive and finite",
            ));
        }
        let tolerances = [self.reltol, self.vntol, self.abstol];
        if !tolerances.iter().all(|t| t.is_finite() && *t >= 0.0)
            || tolerances.iter().all(|t| *t == 0.0)
        {
            return Err(invalid(
                "adaptive transient tolerances must be finite, non-negative, and not all zero",
            ));
        }
        if !self.min_step.is_finite() || self.min_step <= 0.0 {
            return Err(invalid(
                "adaptive transient min_step must be positive and finite",
            ));
        }
        if self.max_step.is_nan() || self.max_step < self.min_step {
            return Err(invalid(
                "adaptive transient max_step must be at least min_step",
            ));
        }
        if self.max_steps == 0 {
            return Err(invalid("adaptive transient max_steps must be positive"));
        }
        Ok(())
    }
}

/// Result of an adaptive transient run.
///
/// `times` and every trace hold the accepted time points only: the initial
/// operating point at `t = 0` followed by each accepted step, ending exactly
/// on the requested stop time. `traces` has one entry per node (ground
/// included as an all-zero trace), exactly like
/// [`crate::TransientSolution`], so each value is a node voltage in volts.
/// `accepted`/`rejected` count the attempted steps, `iterations` counts the
/// Newton iterations spent across every attempt (accepted and rejected), and
/// `min_step_used`/`max_step_used` report the smallest and largest accepted
/// step (the final step may be shorter than `min_step` so the run lands
/// exactly on the stop time, and a breakpoint-landing step may likewise be
/// shorter than `min_step`).
#[derive(Debug, Clone, PartialEq)]
pub struct AdaptiveTransientSolution {
    pub times: Vec<f64>,
    pub traces: BTreeMap<String, Vec<f64>>,
    pub accepted: usize,
    pub rejected: usize,
    pub iterations: usize,
    pub min_step_used: f64,
    pub max_step_used: f64,
}

impl AdaptiveTransientSolution {
    /// One node's waveform over the accepted time axis.
    pub fn trace(&self, node: &str) -> Result<&[f64], SimError> {
        self.traces
            .get(node)
            .map(Vec::as_slice)
            .ok_or_else(|| invalid(format!("unknown node '{node}'")))
    }
}

impl Circuit {
    /// Adaptive backward-Euler transient analysis from the DC operating point.
    ///
    /// Same companion models and Newton solve as [`Circuit::transient`], but
    /// each step's size is chosen by a local-truncation-error (LTE)
    /// controller. Newton runs under the default [`crate::AccuracyMode`]; the
    /// LTE tolerances in [`AdaptiveOptions`] are independent of it (and looser
    /// by default, so the error estimate is not polluted by Newton noise).
    ///
    /// ## LTE estimate
    ///
    /// Backward Euler is first order, so one step's local error, assuming the
    /// previous point is exact, is
    ///
    /// ```text
    /// lte_n = -(h_n^2 / 2) x''(t_n) + O(h_n^3)
    /// ```
    ///
    /// from the Taylor expansion of the exact solution around `t_n`. With
    /// three accepted points the second divided difference
    ///
    /// ```text
    /// x[t0, t1, t2] = ((x2 - x1)/h2 - (x1 - x0)/h1) / (h2 + h1)
    /// ```
    ///
    /// estimates `x''/2`, so the standard divided-difference formula used
    /// here is `lte_n = h_n^2 * x[t_{n-2}, t_{n-1}, t_n]` (conservative by
    /// about a factor of two for a smooth solution). Each unknown is scaled by
    /// its own tolerance, `reltol*|v| + vntol` for a node voltage and
    /// `reltol*|i| + abstol` for a branch current, and the largest ratio is the
    /// step error. The first step has no second difference yet and is accepted
    /// unassessed (still clamped to `[min_step, max_step]`).
    ///
    /// ## Controller
    ///
    /// A step with normalized error above one is rejected and retried at half
    /// the size. An accepted step with error below 0.5 grows the next one by
    /// `0.9 / sqrt(error)` (square root because backward Euler's LTE is second
    /// order in the step), capped at a factor of two. Every step is clamped to
    /// `[min_step, max_step]` and the run always lands exactly on `stop_time`:
    /// the last step is shortened to the remaining interval and may therefore
    /// be shorter than `min_step`.
    ///
    /// Source breakpoints interact with this only through the proposed step:
    /// before each attempt, the step end is clamped down to the next source
    /// breakpoint strictly after the current time when that shortens the
    /// step, so the accepted axis includes breakpoint times and no step
    /// straddles a PWL kink or pulse edge. Error control is unchanged -- a
    /// breakpoint-landing step is assessed (and rejected/halved) exactly
    /// like any other, and the search is strictly greater than the current
    /// time so a breakpoint there never yields a zero-length step.
    ///
    /// ## Errors
    ///
    /// Instead of looping, the run fails when `max_steps` attempts are spent,
    /// when a step already at `min_step` still violates the LTE tolerance, or
    /// when Newton does not converge at `min_step`. The message names the
    /// time, the step, and the last solver message.
    pub fn transient_adaptive(
        &self,
        initial_step: f64,
        stop_time: f64,
        options: AdaptiveOptions,
    ) -> Result<AdaptiveTransientSolution, SimError> {
        options.validate(initial_step, stop_time)?;
        // Source breakpoints landings are clamped in before each attempt
        // below; computed once for the whole run.
        let breakpoints = self.source_breakpoints_until(stop_time);
        let mut x_prev = self.operating_point()?.x();
        // Verilog-A dynamic-operator state at the operating point: ddt starts
        // from the operating-point charge, idt from zero.
        let initial = vec![None; self.elements().len()];
        let mut committed = self.verilog_a_dynamics(&x_prev, &initial, None)?;
        let mut x_prevprev: Option<Vec<f64>> = None;
        let mut t_prev = 0.0;
        let mut t_prevprev: Option<f64> = None;
        let mut step = initial_step.clamp(options.min_step, options.max_step);

        let mut times = vec![0.0];
        let mut traces: BTreeMap<String, Vec<f64>> = BTreeMap::new();
        for (index, name) in self.node_names().iter().enumerate() {
            traces.insert(
                name.clone(),
                vec![if index == 0 { 0.0 } else { x_prev[index - 1] }],
            );
        }
        let mut accepted = 0usize;
        let mut rejected = 0usize;
        let mut iterations = 0usize;
        let mut min_step_used = f64::INFINITY;
        let mut max_step_used = 0.0f64;

        while t_prev < stop_time {
            if accepted + rejected >= options.max_steps {
                return Err(invalid(format!(
                    "adaptive transient hit max_steps = {} at t = {t_prev:e} s \
                     ({accepted} accepted, {rejected} rejected) before stop time {stop_time:e} s",
                    options.max_steps
                )));
            }
            // Land exactly on the stop time: never step past it or exceed `max_step`.
            let remaining = stop_time - t_prev;
            let mut target = if step >= remaining && remaining <= options.max_step {
                stop_time
            } else {
                t_prev + step.min(options.max_step)
            };
            // Clamp to the next source breakpoint BEFORE attempting the
            // step, only when it shortens the step (strictly-greater search
            // inside, so the current time never yields a zero step). The
            // attempt then goes through the unchanged Newton/LTE acceptance
            // below: landing on a breakpoint does not bypass rejection, and
            // a rejected step retries at half the (clamped) size, with the
            // clamp re-applied on every new attempt.
            target = clamp_to_next_breakpoint(t_prev, target, &breakpoints);
            if target < stop_time {
                while target > t_prev && (target - t_prev) > options.max_step {
                    target = f64::from_bits(target.to_bits() - 1);
                }
            }
            let h = target - t_prev;
            let transient = TransientState {
                time_step: h,
                committed: &committed,
                previous: &x_prev,
            };
            let attempt = self.newton_with_accuracy(
                x_prev.clone(),
                Some(target),
                1.0,
                GMIN,
                AccuracyMode::default(),
                Some(&transient),
                |system, iteration| self.stamp_transient_companions(system, &x_prev, h, iteration),
            );
            iterations += attempt.iterations;
            let solution = match attempt.solution {
                Ok(solution) => solution,
                Err(error) => {
                    if h <= options.min_step {
                        match self.robust_transient_step(&x_prev, &committed, target, h) {
                            Ok((solution, spent)) => {
                                iterations += spent;
                                solution
                            }
                            Err(robust_error) => {
                                return Err(invalid(format!(
                                    "adaptive transient Newton failed at t = {t_prev:e} s \
                                     with the minimum step {h:e} s: {robust_error}"
                                )));
                            }
                        }
                    } else {
                        let _ = error;
                        rejected += 1;
                        step = (h / 2.0).max(options.min_step);
                        continue;
                    }
                }
            };

            let x_next = solution.x();
            let (error, worst_node) = match (t_prevprev, x_prevprev.as_deref()) {
                (Some(t0), Some(x0)) => {
                    self.lte_ratio_with_worst_node(&x_next, &x_prev, x0, h, t_prev - t0, &options)
                }
                // No second divided difference yet: accept the first step.
                _ => (0.0, None),
            };
            if error > 1.0 {
                rejected += 1;
                if h <= options.min_step {
                    let node_hint = worst_node
                        .as_deref()
                        .map(|name| format!(", worst node: '{name}'"))
                        .unwrap_or_default();
                    return Err(invalid(format!(
                        "adaptive transient cannot meet the LTE tolerance at t = {t_prev:e} s \
                         with the minimum step {h:e} s (normalized error {error:.3}{node_hint})"
                    )));
                }
                step = (h / 2.0).max(options.min_step);
                continue;
            }

            accepted += 1;
            min_step_used = min_step_used.min(h);
            max_step_used = max_step_used.max(h);
            t_prevprev = Some(t_prev);
            x_prevprev = Some(std::mem::replace(&mut x_prev, x_next));
            committed = self.verilog_a_dynamics(&x_prev, &committed, Some(h))?;
            t_prev = target;
            times.push(target);
            for (index, name) in self.node_names().iter().enumerate() {
                let value = if index == 0 { 0.0 } else { x_prev[index - 1] };
                traces.get_mut(name).unwrap().push(value);
            }
            if t_prev >= stop_time {
                break;
            }
            let factor = if error < 0.5 {
                (0.9 / error.max(1e-12).sqrt()).min(2.0)
            } else {
                1.0
            };
            step = (h * factor).clamp(options.min_step, options.max_step);
        }

        Ok(AdaptiveTransientSolution {
            times,
            traces,
            accepted,
            rejected,
            iterations,
            min_step_used,
            max_step_used,
        })
    }

    /// Normalized LTE estimate of one backward-Euler step, from the second
    /// divided difference of the last three accepted points, paired with the
    /// worst node name when available.
    ///
    /// Returns the largest ratio `|h^2 x[t0,t1,t2]| / (tol + reltol |x|)` over
    /// every unknown, where `tol` is `vntol` for a node voltage and `abstol`
    /// for a branch current. A ratio above one means the step is too large.
    fn lte_ratio_with_worst_node(
        &self,
        x_next: &[f64],
        x_prev: &[f64],
        x_prevprev: &[f64],
        step: f64,
        previous_step: f64,
        options: &AdaptiveOptions,
    ) -> (f64, Option<String>) {
        use crate::Element;

        let voltage_unknowns = self.node_names.len() - 1;
        // Voltage-source branch currents are algebraic KCL multipliers whose
        // Newton residual scales with `(C/h) * dv_tol` and diverges as `h -> 0`;
        // only node voltages and inductor branch currents are differential states
        // governed by local truncation error.
        let mut differential_branches: Vec<Option<String>> = Vec::new();
        for element in &self.elements {
            match element {
                Element::Inductor { name, .. } => differential_branches.push(Some(name.clone())),
                Element::VoltageSource { .. } => differential_branches.push(None),
                _ => {}
            }
        }
        let mut worst = 0.0f64;
        let mut worst_node: Option<String> = None;
        for index in 0..x_next.len() {
            let is_voltage = index < voltage_unknowns;
            let state_name = if is_voltage {
                self.node_names[index + 1].clone()
            } else {
                let branch_idx = index - voltage_unknowns;
                match differential_branches.get(branch_idx) {
                    Some(Some(inductor_name)) => inductor_name.clone(),
                    _ => continue,
                }
            };
            let next_slope = (x_next[index] - x_prev[index]) / step;
            let previous_slope = (x_prev[index] - x_prevprev[index]) / previous_step;
            let second_divided_difference = (next_slope - previous_slope) / (step + previous_step);
            let lte = step * step * second_divided_difference;
            let absolute = if is_voltage {
                options.vntol
            } else {
                options.abstol
            };
            let scale = absolute + options.reltol * x_next[index].abs();
            let ratio = if !lte.is_finite() {
                f64::INFINITY
            } else if scale > 0.0 {
                (lte / scale).abs()
            } else if lte == 0.0 {
                0.0
            } else {
                f64::INFINITY
            };
            if ratio > worst || worst_node.is_none() {
                worst = ratio;
                worst_node = Some(state_name);
            }
        }
        (worst, worst_node)
    }
}
