//! Deterministic bounded optimization, variation/yield estimation, and
//! sensitivity analysis.
//!
//! Everything here is deterministic: parameters live in `BTreeMap`s, so every
//! loop runs in sorted name order and repeats bit-for-bit given the same
//! inputs.
//!
//! # Minimizer algorithm
//!
//! [`minimize`] is a projected steepest-descent method with an Armijo
//! backtracking line search:
//!
//! 1. The initial parameter vector is clamped into its bounds.
//! 2. The gradient is a finite difference per parameter, in sorted name
//!    order. The perturbation is `h = step_scale * 1e-6 * (1 + |x|)`, shrunk
//!    to the room left to a bound: central differences when both sides have
//!    room, one-sided differences at a bound.
//! 3. A gradient component is *projected out* when it points outside the box:
//!    at the lower bound a positive gradient becomes zero, at the upper bound
//!    a negative gradient becomes zero. The run converges when the largest
//!    projected component is at most `tolerance`.
//! 4. The search direction is the negative projected gradient. Backtracking
//!    starts at step 1 and halves the step (at most 60 times) until the
//!    Armijo condition `f(x + a d) <= f(x) + 1e-4 * a * g . d` holds for the
//!    trial point clamped into the bounds. When no step decreases the
//!    objective the run ends with `converged = false`.
//! 5. After an accepted step the run also converges when the step is at most
//!    `tolerance * (1 + ||x||_inf)`.
//!
//! Objective errors are never turned into ordinary objective values: an
//! error stops the run and is reported as `converged = false` with a `NaN`
//! objective, which can never be mistaken for a measurement.
//!
//! # Yield and the Wilson interval
//!
//! [`yield_estimate`] evaluates the spec once per deterministic Monte Carlo
//! sample, in sample order, and counts the passes. The 95% confidence
//! interval is the Wilson score interval (Wilson, "Probable inference, the
//! law of succession, and statistical inference", JASA 1927) with
//! `z = 1.959963984540054`:
//!
//! `center = (p + z^2 / 2n) / (1 + z^2 / n)`
//!
//! `half   = z / (1 + z^2 / n) * sqrt(p (1 - p) / n + z^2 / 4n^2)`
//!
//! clamped to `[0, 1]`. Unlike the normal approximation it stays inside
//! `[0, 1]` and behaves at `p = 0` and `p = 1`. With no samples there is no
//! estimate: `yield_fraction` is `NaN` and the interval is `(0, 1)`.
//!
//! # Sensitivity
//!
//! [`sensitivity`] normalizes a gradient into relative sensitivities
//! `d(output)/d(param) * param / output`, reported for every parameter that
//! has both a value and a gradient component, in sorted name order. A zero
//! output is not special-cased: IEEE division yields infinities or `NaN`.

use std::collections::BTreeMap;

use crate::montecarlo::MonteCarlo;

/// Armijo sufficient-decrease constant.
const ARMIJO_DECREASE: f64 = 1e-4;

/// Relative finite-difference perturbation before the `step_scale` factor.
const FINITE_DIFFERENCE_STEP: f64 = 1e-6;

/// Maximum number of line-search halvings per iteration.
const MAX_BACKTRACKING: usize = 60;

/// Two-sided standard normal quantile for a 95% interval.
const Z_95: f64 = 1.959_963_984_540_054;

/// A bounded parameter vector.
///
/// `values` holds the current value of every parameter and `bounds` its box
/// `(low, high)`. Both maps are keyed by parameter name and iterate in sorted
/// order, which is the deterministic order used everywhere in this module.
#[derive(Debug, Clone, PartialEq)]
pub struct Parameters {
    pub values: BTreeMap<String, f64>,
    pub bounds: BTreeMap<String, (f64, f64)>,
}

impl Parameters {
    /// Builds a parameter vector after [`Parameters::validate`].
    pub fn new(
        values: BTreeMap<String, f64>,
        bounds: BTreeMap<String, (f64, f64)>,
    ) -> Result<Parameters, String> {
        let parameters = Parameters { values, bounds };
        parameters.validate()?;
        Ok(parameters)
    }

    /// Checks that every value is finite, every bound is finite with
    /// `low < high`, and values and bounds name exactly the same parameters.
    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in &self.values {
            if !value.is_finite() {
                return Err(format!("parameter {name:?} must be finite, got {value}"));
            }
            let Some(&(low, high)) = self.bounds.get(name) else {
                return Err(format!("parameter {name:?} has no bounds"));
            };
            if !low.is_finite() || !high.is_finite() {
                return Err(format!(
                    "bounds for {name:?} must be finite, got ({low}, {high})"
                ));
            }
            if low >= high {
                return Err(format!(
                    "bounds for {name:?} must satisfy low < high, got ({low}, {high})"
                ));
            }
        }
        for name in self.bounds.keys() {
            if !self.values.contains_key(name) {
                return Err(format!("bounds for {name:?} have no parameter value"));
            }
        }
        Ok(())
    }

    /// Clamps every value into its bounds.
    ///
    /// A bound that is not a finite `low <= high` pair is left alone instead
    /// of panicking; [`Parameters::validate`] reports it.
    pub fn clamp(&mut self) {
        for (name, value) in &mut self.values {
            if let Some(&(low, high)) = self.bounds.get(name)
                && low.is_finite()
                && high.is_finite()
                && low <= high
            {
                *value = value.clamp(low, high);
            }
        }
    }

    /// Returns a clamped copy.
    pub fn clamped(&self) -> Parameters {
        let mut copy = self.clone();
        copy.clamp();
        copy
    }
}

/// Tuning for [`minimize`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OptimizeOptions {
    /// Maximum number of accepted descent steps.
    pub max_iterations: usize,
    /// Convergence threshold for the projected gradient and the step size.
    pub tolerance: f64,
    /// Scale of the finite-difference perturbation,
    /// `h = step_scale * 1e-6 * (1 + |x|)`.
    pub step_scale: f64,
}

impl Default for OptimizeOptions {
    fn default() -> OptimizeOptions {
        OptimizeOptions {
            max_iterations: 1_000,
            tolerance: 1e-8,
            step_scale: 1.0,
        }
    }
}

/// Outcome of [`minimize`].
#[derive(Debug, Clone, PartialEq)]
pub struct OptimizeResult {
    /// Best accepted parameter vector.
    pub parameters: Parameters,
    /// Objective at `parameters`; `NaN` when the objective failed.
    pub objective: f64,
    /// Number of accepted descent steps.
    pub iterations: usize,
    /// Whether a convergence test was met (never true after a failure).
    pub converged: bool,
    /// Objective values: the initial value, then one per accepted step.
    pub history: Vec<f64>,
}

/// Minimizes a bounded objective (see the module documentation for the
/// algorithm).
///
/// `objective` is called with clamped parameter vectors only. The initial
/// values are clamped into their bounds first; if the parameters are invalid
/// (see [`Parameters::validate`]) the result is `converged = false` with a
/// `NaN` objective and no history. An objective error stops the run the same
/// way, keeping the parameters and history accepted so far.
pub fn minimize(
    mut objective: impl FnMut(&Parameters) -> Result<f64, String>,
    initial: Parameters,
    options: OptimizeOptions,
) -> OptimizeResult {
    let mut point = initial.clamped();
    if point.validate().is_err() {
        return failure(point, 0, Vec::new());
    }
    let mut value = match objective(&point) {
        Ok(value) => value,
        Err(_) => return failure(point, 0, Vec::new()),
    };
    let mut history = vec![value];
    if !value.is_finite() {
        return OptimizeResult {
            parameters: point,
            objective: value,
            iterations: 0,
            converged: false,
            history,
        };
    }
    let mut iterations = 0;
    let mut converged = false;
    while iterations < options.max_iterations {
        let gradient =
            match finite_difference_gradient(&mut objective, &point, value, options.step_scale) {
                Ok(gradient) => gradient,
                Err(_) => return failure(point, iterations, history),
            };
        let projected = projected_gradient(&point, &gradient);
        if infinity_norm(&projected) <= options.tolerance {
            converged = true;
            break;
        }
        let direction: BTreeMap<String, f64> = projected
            .iter()
            .map(|(name, component)| (name.clone(), -component))
            .collect();
        let mut alpha = 1.0;
        let mut accepted: Option<(Parameters, f64)> = None;
        for _ in 0..MAX_BACKTRACKING {
            let trial = take_step(&point, &direction, alpha);
            if trial.values == point.values {
                break;
            }
            match objective(&trial) {
                Ok(trial_value) => {
                    let predicted = armijo_slope(&gradient, &point, &trial);
                    if trial_value.is_finite() && trial_value <= value + ARMIJO_DECREASE * predicted
                    {
                        accepted = Some((trial, trial_value));
                        break;
                    }
                }
                Err(_) => return failure(point, iterations, history),
            }
            alpha *= 0.5;
        }
        let Some((trial, trial_value)) = accepted else {
            break;
        };
        let step_norm = max_difference(&point.values, &trial.values);
        let scale = 1.0 + infinity_norm(&point.values);
        point = trial;
        value = trial_value;
        history.push(value);
        iterations += 1;
        if step_norm <= options.tolerance * scale {
            converged = true;
            break;
        }
    }
    OptimizeResult {
        parameters: point,
        objective: value,
        iterations,
        converged,
        history,
    }
}

/// A failed run: parameters and history accepted so far, `NaN` objective.
fn failure(parameters: Parameters, iterations: usize, history: Vec<f64>) -> OptimizeResult {
    OptimizeResult {
        parameters,
        objective: f64::NAN,
        iterations,
        converged: false,
        history,
    }
}

/// Finite-difference gradient in sorted parameter order.
fn finite_difference_gradient(
    objective: &mut impl FnMut(&Parameters) -> Result<f64, String>,
    point: &Parameters,
    base: f64,
    step_scale: f64,
) -> Result<BTreeMap<String, f64>, String> {
    let scale = if step_scale.is_finite() && step_scale > 0.0 {
        step_scale
    } else {
        1.0
    };
    let mut gradient = BTreeMap::new();
    for (name, &value) in &point.values {
        let (low, high) = point.bounds[name];
        let h = scale * FINITE_DIFFERENCE_STEP * (1.0 + value.abs());
        let forward = (high - value).min(h);
        let backward = (value - low).min(h);
        let derivative = match (forward > 0.0, backward > 0.0) {
            (true, true) => {
                let plus = evaluate(objective, point, name, value + forward)?;
                let minus = evaluate(objective, point, name, value - backward)?;
                (plus - minus) / (forward + backward)
            }
            (true, false) => {
                let plus = evaluate(objective, point, name, value + forward)?;
                (plus - base) / forward
            }
            (false, true) => {
                let minus = evaluate(objective, point, name, value - backward)?;
                (base - minus) / backward
            }
            // validate() requires low < high, so this is unreachable.
            (false, false) => 0.0,
        };
        gradient.insert(name.clone(), derivative);
    }
    Ok(gradient)
}

/// Evaluates the objective at `point` with one value replaced.
fn evaluate(
    objective: &mut impl FnMut(&Parameters) -> Result<f64, String>,
    point: &Parameters,
    name: &str,
    value: f64,
) -> Result<f64, String> {
    let mut perturbed = point.clone();
    perturbed.values.insert(name.to_string(), value);
    objective(&perturbed)
}

/// Zeroes gradient components that point outside the parameter box.
fn projected_gradient(
    point: &Parameters,
    gradient: &BTreeMap<String, f64>,
) -> BTreeMap<String, f64> {
    gradient
        .iter()
        .map(|(name, &component)| {
            let (low, high) = point.bounds[name];
            let value = point.values[name];
            let blocked = (value <= low && component > 0.0) || (value >= high && component < 0.0);
            (name.clone(), if blocked { 0.0 } else { component })
        })
        .collect()
}

/// Moves along `direction` by `alpha`, clamping into the bounds.
fn take_step(point: &Parameters, direction: &BTreeMap<String, f64>, alpha: f64) -> Parameters {
    let mut trial = point.clone();
    let bounds = trial.bounds.clone();
    for (name, value) in &mut trial.values {
        if let Some(&component) = direction.get(name) {
            let (low, high) = bounds[name];
            *value = (*value + alpha * component).clamp(low, high);
        }
    }
    trial
}

/// Directional derivative of the actual (clamped) step.
fn armijo_slope(gradient: &BTreeMap<String, f64>, from: &Parameters, to: &Parameters) -> f64 {
    let mut slope = 0.0;
    for (name, component) in gradient {
        slope += component * (to.values[name] - from.values[name]);
    }
    slope
}

/// Largest absolute value, `NaN` if any value is `NaN`.
fn infinity_norm(values: &BTreeMap<String, f64>) -> f64 {
    let mut norm = 0.0;
    for value in values.values() {
        let magnitude = value.abs();
        if magnitude.is_nan() {
            return f64::NAN;
        }
        if magnitude > norm {
            norm = magnitude;
        }
    }
    norm
}

/// Largest absolute difference per key, `NaN` if any difference is `NaN`.
fn max_difference(left: &BTreeMap<String, f64>, right: &BTreeMap<String, f64>) -> f64 {
    let mut norm = 0.0;
    for (name, value) in left {
        let difference = (value - right[name]).abs();
        if difference.is_nan() {
            return f64::NAN;
        }
        if difference > norm {
            norm = difference;
        }
    }
    norm
}

/// Outcome of [`yield_estimate`].
#[derive(Debug, Clone, PartialEq)]
pub struct YieldResult {
    /// Number of Monte Carlo samples evaluated.
    pub samples: usize,
    /// Number of samples the spec accepted.
    pub passing: usize,
    /// `passing / samples`; `NaN` when there are no samples.
    pub yield_fraction: f64,
    /// Wilson 95% score interval for the yield.
    pub confidence_interval_95: (f64, f64),
}

/// Estimates yield over the deterministic samples of a Monte Carlo run.
///
/// The spec is applied in sample order and must be a pure predicate: the
/// draws are exactly [`MonteCarlo::samples`]. The interval is the Wilson
/// score interval documented in the module documentation.
pub fn yield_estimate(
    spec: impl Fn(&BTreeMap<String, f64>) -> bool,
    monte_carlo: &MonteCarlo,
) -> YieldResult {
    let draws = monte_carlo.samples();
    let samples = draws.len();
    let passing = draws.iter().filter(|draw| spec(draw)).count();
    if samples == 0 {
        return YieldResult {
            samples,
            passing,
            yield_fraction: f64::NAN,
            confidence_interval_95: (0.0, 1.0),
        };
    }
    YieldResult {
        samples,
        passing,
        yield_fraction: passing as f64 / samples as f64,
        confidence_interval_95: wilson_interval(passing, samples),
    }
}

/// Wilson score interval at 95%, clamped to `[0, 1]`.
fn wilson_interval(passing: usize, samples: usize) -> (f64, f64) {
    let n = samples as f64;
    let p = passing as f64 / n;
    let z_squared = Z_95 * Z_95;
    let denominator = 1.0 + z_squared / n;
    let center = (p + z_squared / (2.0 * n)) / denominator;
    let half = Z_95 / denominator * (p * (1.0 - p) / n + z_squared / (4.0 * n * n)).sqrt();
    // Pin the degenerate ends exactly (k = 0 and k = n give a zero lower bound
    // and a unit upper bound analytically; this drops the rounding residue).
    let lower = if passing == 0 {
        0.0
    } else {
        (center - half).max(0.0)
    };
    let upper = if passing == samples {
        1.0
    } else {
        (center + half).min(1.0)
    };
    (lower, upper)
}

/// Relative sensitivity `d(output)/d(param) * param/output` per parameter.
///
/// Iterates `parameters` in sorted order and reports only names that also
/// appear in `gradient`. A zero `output` is not special-cased: IEEE division
/// yields infinities or `NaN`.
pub fn sensitivity(
    gradient: &BTreeMap<String, f64>,
    parameters: &BTreeMap<String, f64>,
    output: f64,
) -> BTreeMap<String, f64> {
    parameters
        .iter()
        .filter_map(|(name, value)| {
            gradient
                .get(name)
                .map(|component| (name.clone(), component * value / output))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::montecarlo::{Distribution, Variation};

    fn parameters(values: &[(&str, f64)], bounds: &[(&str, (f64, f64))]) -> Parameters {
        Parameters::new(
            values
                .iter()
                .map(|(name, value)| (name.to_string(), *value))
                .collect(),
            bounds
                .iter()
                .map(|(name, bound)| (name.to_string(), *bound))
                .collect(),
        )
        .unwrap()
    }

    #[test]
    fn a_quadratic_bowl_reaches_its_known_optimum() {
        let initial = parameters(
            &[("x", 0.0), ("y", 0.0), ("z", 0.0)],
            &[
                ("x", (-10.0, 10.0)),
                ("y", (-10.0, 10.0)),
                ("z", (-10.0, 10.0)),
            ],
        );
        let result = minimize(
            |p| {
                Ok((p.values["x"] - 1.5).powi(2)
                    + 2.0 * (p.values["y"] + 2.5).powi(2)
                    + 0.5 * (p.values["z"] - 4.0).powi(2))
            },
            initial,
            OptimizeOptions::default(),
        );
        assert!(result.converged, "history: {:?}", result.history);
        assert!((result.parameters.values["x"] - 1.5).abs() < 1e-6);
        assert!((result.parameters.values["y"] + 2.5).abs() < 1e-6);
        assert!((result.parameters.values["z"] - 4.0).abs() < 1e-6);
        assert!(result.objective < 1e-12);
        // The accepted history is monotone non-increasing.
        assert!(
            result.history.windows(2).all(|pair| pair[1] <= pair[0]),
            "history: {:?}",
            result.history
        );
    }

    #[test]
    fn an_optimum_outside_the_bounds_is_clamped_to_the_boundary() {
        let initial = parameters(&[("x", 0.0)], &[("x", (0.0, 2.0))]);
        let result = minimize(
            |p| Ok((p.values["x"] - 5.0).powi(2)),
            initial,
            OptimizeOptions::default(),
        );
        assert!(result.converged, "history: {:?}", result.history);
        assert!((result.parameters.values["x"] - 2.0).abs() < 1e-12);
        assert!((result.objective - 9.0).abs() < 1e-9);
    }

    #[test]
    fn a_non_smooth_objective_converges_or_reports_failure_honestly() {
        // |x - 0.3| has a kink minimum at 0.3.
        let initial = parameters(&[("x", 0.0)], &[("x", (-5.0, 5.0))]);
        let result = minimize(
            |p| Ok((p.values["x"] - 0.3).abs()),
            initial,
            OptimizeOptions::default(),
        );
        if result.converged {
            assert!(
                (result.parameters.values["x"] - 0.3).abs() < 1e-3,
                "converged away from the kink: {}",
                result.parameters.values["x"]
            );
        } else {
            // An honest failure still reports the last accepted objective.
            assert_eq!(result.history.last().copied().unwrap(), result.objective);
        }

        // A linear objective has no minimum: convergence must not be claimed.
        let initial = parameters(&[("x", 0.0)], &[("x", (-1e9, 1e9))]);
        let result = minimize(
            |p| Ok(p.values["x"]),
            initial,
            OptimizeOptions {
                max_iterations: 25,
                tolerance: 1e-12,
                step_scale: 1.0,
            },
        );
        assert!(!result.converged);
        assert_eq!(25, result.iterations);
        assert_eq!(26, result.history.len());
        assert!(result.history.windows(2).all(|pair| pair[1] < pair[0]));
    }

    #[test]
    fn the_same_options_reproduce_the_same_history() {
        let initial = parameters(
            &[("x", -3.0), ("y", 7.0)],
            &[("x", (-9.0, 9.0)), ("y", (-9.0, 9.0))],
        );
        let objective = |p: &Parameters| {
            Ok((p.values["x"] - 0.25).powi(2) + 3.0 * (p.values["y"] + 1.5).powi(2))
        };
        let first = minimize(objective, initial.clone(), OptimizeOptions::default());
        let second = minimize(objective, initial, OptimizeOptions::default());
        assert_eq!(first, second);
        assert_eq!(first.history, second.history);
    }

    #[test]
    fn objective_errors_are_not_turned_into_objective_values() {
        let initial = parameters(&[("x", 0.0)], &[("x", (-1.0, 1.0))]);
        let result = minimize(
            |p| {
                if p.values["x"] > 0.5 {
                    Err("simulator diverged".to_string())
                } else {
                    Ok(-p.values["x"])
                }
            },
            initial,
            OptimizeOptions::default(),
        );
        assert!(!result.converged);
        assert!(result.objective.is_nan());
        assert!(result.history.iter().all(|value| value.is_finite()));
    }

    #[test]
    fn invalid_bounds_and_parameters_are_rejected() {
        let value = BTreeMap::from([("x".to_string(), 0.0)]);
        let bound = |low: f64, high: f64| BTreeMap::from([("x".to_string(), (low, high))]);
        // low == high and low > high are rejected.
        assert!(Parameters::new(value.clone(), bound(1.0, 1.0)).is_err());
        assert!(Parameters::new(value.clone(), bound(2.0, 1.0)).is_err());
        // A value without bounds, and bounds without a value, are rejected.
        assert!(Parameters::new(value.clone(), BTreeMap::new()).is_err());
        assert!(Parameters::new(BTreeMap::new(), bound(0.0, 1.0)).is_err());
        // Non-finite values and bounds are rejected.
        assert!(
            Parameters::new(
                BTreeMap::from([("x".to_string(), f64::NAN)]),
                bound(0.0, 1.0)
            )
            .is_err()
        );
        assert!(Parameters::new(value.clone(), bound(f64::NEG_INFINITY, 1.0)).is_err());
        // Clamping keeps values inside their box.
        let mut clamped = Parameters {
            values: BTreeMap::from([("x".to_string(), 5.0)]),
            bounds: bound(-1.0, 1.0),
        };
        clamped.clamp();
        assert_eq!(1.0, clamped.values["x"]);
        // minimize() refuses invalid parameters instead of panicking.
        let result = minimize(
            |_| Ok(0.0),
            Parameters {
                values: BTreeMap::from([("x".to_string(), 0.0)]),
                bounds: bound(1.0, -1.0),
            },
            OptimizeOptions::default(),
        );
        assert!(!result.converged);
        assert!(result.objective.is_nan());
    }

    fn uniform_experiment(seed: u64, samples: usize, low: f64, high: f64) -> MonteCarlo {
        MonteCarlo {
            seed,
            samples,
            variations: vec![Variation {
                parameter: "u".to_string(),
                distribution: Distribution::Uniform { low, high },
            }],
        }
    }

    #[test]
    fn a_uniform_spec_yield_matches_the_analytic_fraction_exactly() {
        let experiment = uniform_experiment(11, 1_000, -1.0, 3.0);
        // Every draw lies inside the support: analytic yield 1.
        let inside = yield_estimate(|sample| (-1.0..=3.0).contains(&sample["u"]), &experiment);
        assert_eq!(1_000, inside.samples);
        assert_eq!(1_000, inside.passing);
        assert_eq!(1.0, inside.yield_fraction);
        assert_eq!(1.0, inside.confidence_interval_95.1);
        // No draw can be below the support: analytic yield 0.
        let outside = yield_estimate(|sample| sample["u"] < -1.0, &experiment);
        assert_eq!(0, outside.passing);
        assert_eq!(0.0, outside.yield_fraction);
        assert_eq!(0.0, outside.confidence_interval_95.0);
        // A zero-standard-deviation normal is a constant: exact again.
        let constant = MonteCarlo {
            seed: 5,
            samples: 100,
            variations: vec![Variation {
                parameter: "v".to_string(),
                distribution: Distribution::Normal {
                    mean: 0.5,
                    stddev: 0.0,
                },
            }],
        };
        let half = yield_estimate(|sample| sample["v"] <= 0.5, &constant);
        assert_eq!(100, half.passing);
        assert_eq!(1.0, half.yield_fraction);
        // An empty run has no estimate, but a whole interval.
        let empty = yield_estimate(|_| true, &uniform_experiment(1, 0, 0.0, 1.0));
        assert_eq!(0, empty.samples);
        assert!(empty.yield_fraction.is_nan());
        assert_eq!((0.0, 1.0), empty.confidence_interval_95);
    }

    #[test]
    fn a_normal_spec_yield_matches_the_analytic_cdf_within_one_percent() {
        let experiment = MonteCarlo {
            seed: 42,
            samples: 20_000,
            variations: vec![Variation {
                parameter: "vth".to_string(),
                distribution: Distribution::Normal {
                    mean: 0.5,
                    stddev: 0.02,
                },
            }],
        };
        // Phi(0) = 0.5 at the mean.
        let at_mean = yield_estimate(|sample| sample["vth"] <= 0.5, &experiment);
        assert!(
            (at_mean.yield_fraction - 0.5).abs() < 0.01,
            "yield {} vs analytic 0.5",
            at_mean.yield_fraction
        );
        // Phi(1) = 0.8413447460685429 at mean + stddev.
        let analytic = 0.841_344_746_068_542_9;
        let at_one_sigma = yield_estimate(|sample| sample["vth"] <= 0.52, &experiment);
        assert!(
            (at_one_sigma.yield_fraction - analytic).abs() < 0.01,
            "yield {} vs analytic {analytic}",
            at_one_sigma.yield_fraction
        );
        // The 95% interval covers the analytic value.
        let (low, high) = at_one_sigma.confidence_interval_95;
        assert!(
            low <= analytic && analytic <= high,
            "interval ({low}, {high})"
        );
    }

    #[test]
    fn variation_ordering_is_deterministic() {
        let experiment = MonteCarlo {
            seed: 7,
            samples: 16,
            variations: vec![
                Variation {
                    parameter: "B".to_string(),
                    distribution: Distribution::Uniform {
                        low: 0.0,
                        high: 1.0,
                    },
                },
                Variation {
                    parameter: "A".to_string(),
                    distribution: Distribution::Uniform {
                        low: 0.0,
                        high: 1.0,
                    },
                },
            ],
        };
        let first = yield_estimate(|sample| sample["A"] < sample["B"], &experiment);
        let second = yield_estimate(|sample| sample["A"] < sample["B"], &experiment);
        assert_eq!(first, second);
        // The spec sees every sample exactly once, with sorted keys.
        let seen = std::cell::RefCell::new(Vec::new());
        let _ = yield_estimate(
            |sample| {
                seen.borrow_mut()
                    .push(sample.keys().cloned().collect::<Vec<_>>());
                true
            },
            &experiment,
        );
        let seen = seen.into_inner();
        assert_eq!(16, seen.len());
        for keys in seen {
            assert_eq!(vec!["A".to_string(), "B".to_string()], keys);
        }
    }

    #[test]
    fn sensitivity_of_a_linear_function_is_analytic() {
        // output = 3 x + 2 y at (2, 5) = 16.
        let gradient = BTreeMap::from([
            ("y".to_string(), 2.0),
            ("x".to_string(), 3.0),
            ("unused".to_string(), 9.0),
        ]);
        let parameters = BTreeMap::from([("x".to_string(), 2.0), ("y".to_string(), 5.0)]);
        let result = sensitivity(&gradient, &parameters, 16.0);
        assert_eq!(
            BTreeMap::from([("x".to_string(), 0.375), ("y".to_string(), 0.625)]),
            result
        );
        // Relative sensitivities of a linear homogeneous output sum to one.
        assert_eq!(1.0, result.values().sum::<f64>());
        // Sorted key order, and gradient-only names are not reported.
        assert_eq!(
            vec!["x", "y"],
            result.keys().map(String::as_str).collect::<Vec<_>>()
        );
    }
}
