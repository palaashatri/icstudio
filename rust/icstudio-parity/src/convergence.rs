//! Convergence studies: for a representative case of each resolution-
//! parameterised solver, sweep the resolution and record the error sequence.
//!
//! A record either asserts a documented plateau (the error stops improving
//! because the discretisation is already exact or the remaining error is set
//! by another parameter) or an expected observed order `p` in
//! `error ~ h^p`, computed from the last refinement pair as
//! `ln(e_prev/e_last) / ln(h_prev/h_last)`.
//!
//! Engines without a public resolution parameter are not listed here: DRC and
//! LVS are exact integer-geometry algorithms, the compact model's iteration
//! caps are fixed, and EM/IR is a direct linear solve. Their documented
//! accuracy limits live in the accuracy envelopes instead.

use icstudio_experiment::{Distribution, MonteCarlo, Variation};
use icstudio_pex::{
    Boundaries, Boundary, C0, Conductor as PexConductor, DielectricLayer, EPS0,
    ElectrostaticExtraction, ElectrostaticOptions, Em3dOptions, Em3dSolver, Em3dSource,
    FieldComponent, Microring, extract_electrostatic, run_em3d,
};
use icstudio_project::Rect;
use icstudio_spice::Circuit;

use crate::fixtures::{
    RC_TAU, rc_step_circuit, thermal_slab_resistance, thermal_slab_sources, thermal_slab_stack,
    thermal_solver,
};

/// How a study's error sequence is judged.
enum Expectation {
    /// The measured order must fall in `[low, high]`.
    Order { low: f64, high: f64 },
    /// Errors must be non-increasing from `from` on, allowing `slack` of
    /// relative wobble (a documented plateau).
    /// Errors must be non-increasing from `from` on, allowing `slack` of
    /// relative wobble, or already below `floor` (the round-off plateau).
    Plateau { from: usize, slack: f64, floor: f64 },
}

/// One recorded convergence study.
#[derive(Debug, Clone, PartialEq)]
pub struct ConvergenceRecord {
    pub engine: String,
    pub case: String,
    pub parameter: String,
    pub values: Vec<f64>,
    pub errors: Vec<f64>,
    pub observed_order: Option<f64>,
    pub passed: bool,
    pub verdict: String,
}

impl ConvergenceRecord {
    fn failed(engine: &str, case: &str, parameter: &str, error: impl std::fmt::Display) -> Self {
        ConvergenceRecord {
            engine: engine.to_string(),
            case: case.to_string(),
            parameter: parameter.to_string(),
            values: Vec::new(),
            errors: Vec::new(),
            observed_order: None,
            passed: false,
            verdict: format!("engine error: {error}"),
        }
    }

    pub fn to_json(&self) -> String {
        format!(
            "    {{\n      \"engine\": \"{}\",\n      \"case\": \"{}\",\n      \"parameter\": \"{}\",\n      \"values\": [{}],\n      \"errors\": [{}],\n      \"observedOrder\": {},\n      \"passed\": {},\n      \"verdict\": \"{}\"\n    }}",
            icstudio_platform::escape(&self.engine),
            icstudio_platform::escape(&self.case),
            icstudio_platform::escape(&self.parameter),
            numbers(&self.values),
            numbers(&self.errors),
            self.observed_order
                .map(crate::number)
                .unwrap_or_else(|| "null".to_string()),
            self.passed,
            icstudio_platform::escape(&self.verdict)
        )
    }

    pub fn from_json(value: &icstudio_platform::JsonValue) -> Result<Self, String> {
        let object = crate::as_object(value, "convergence record")?;
        let observed_order = match object.get("observedOrder") {
            Some(icstudio_platform::JsonValue::Number(raw)) => Some(
                raw.parse()
                    .map_err(|error| format!("invalid observedOrder: {error}"))?,
            ),
            Some(icstudio_platform::JsonValue::Null) | None => None,
            Some(_) => return Err("observedOrder is not a number or null".to_string()),
        };
        Ok(ConvergenceRecord {
            engine: crate::string_field(object, "engine", "convergence record")?,
            case: crate::string_field(object, "case", "convergence record")?,
            parameter: crate::string_field(object, "parameter", "convergence record")?,
            values: number_array(object, "values")?,
            errors: number_array(object, "errors")?,
            observed_order,
            passed: crate::bool_field(object, "passed", "convergence record")?,
            verdict: crate::string_field(object, "verdict", "convergence record")?,
        })
    }
}

pub(crate) fn numbers(values: &[f64]) -> String {
    values
        .iter()
        .map(|value| crate::number(*value))
        .collect::<Vec<_>>()
        .join(", ")
}

fn number_array(object: &icstudio_platform::JsonObject, key: &str) -> Result<Vec<f64>, String> {
    crate::array_field(object, key, "convergence record")?
        .iter()
        .map(|value| {
            value
                .as_f64()
                .ok_or_else(|| format!("'{key}' contains a non-number"))
        })
        .collect()
}

/// Order of the last refinement pair whose errors are above round-off.
fn observed_order(values: &[f64], errors: &[f64]) -> Option<f64> {
    let floor = 1e-12;
    for index in (1..errors.len()).rev() {
        let (previous, last) = (errors[index - 1], errors[index]);
        if previous > floor && last > floor && previous.is_finite() && last.is_finite() {
            // Parameter values may decrease (a time step) or increase (a cell
            // count); the ratio is taken in the decreasing-error direction.
            let ratio = values[index - 1] / values[index];
            if ratio > 0.0 && (ratio - 1.0).abs() > f64::EPSILON {
                // Magnitude of the exponent: a decreasing error has a
                // positive exponent whichever way the parameter moves.
                return Some(((previous / last).ln() / ratio.ln()).abs());
            }
        }
    }
    None
}

fn converge(
    engine: &str,
    case: &str,
    parameter: &str,
    values: Vec<f64>,
    errors: Vec<f64>,
    expectation: Expectation,
    note: &str,
) -> ConvergenceRecord {
    assert_eq!(
        values.len(),
        errors.len(),
        "{engine}/{case}: length mismatch"
    );
    let order = observed_order(&values, &errors);
    let (passed, detail) = match expectation {
        Expectation::Order { low, high } => {
            let passed = order
                .map(|order| order >= low && order <= high)
                .unwrap_or(false);
            (
                passed,
                format!(
                    "observed order {} ({} the accepted {low}..{high} window)",
                    order
                        .map(crate::number)
                        .unwrap_or_else(|| "n/a".to_string()),
                    if passed { "inside" } else { "outside" }
                ),
            )
        }
        Expectation::Plateau { from, slack, floor } => {
            let mut passed = true;
            for index in from + 1..errors.len() {
                if errors[index] <= floor {
                    continue;
                }
                if errors[index] > errors[index - 1] * slack + 1e-15 {
                    passed = false;
                }
            }
            (
                passed,
                format!(
                    "errors non-increasing from index {from} within {slack}x, or below the {floor} round-off plateau (documented)"
                ),
            )
        }
    };
    ConvergenceRecord {
        engine: engine.to_string(),
        case: case.to_string(),
        parameter: parameter.to_string(),
        values,
        errors,
        observed_order: order,
        passed,
        verdict: format!("{note}; {detail}"),
    }
}

fn guarded(
    engine: &str,
    case: &str,
    parameter: &str,
    body: impl FnOnce() -> Result<ConvergenceRecord, String>,
) -> ConvergenceRecord {
    body().unwrap_or_else(|error| ConvergenceRecord::failed(engine, case, parameter, error))
}

/// Every convergence study, one per resolution-parameterised engine family.
pub fn studies() -> Vec<ConvergenceRecord> {
    vec![
        spice_rc_time_step(),
        pex_electrostatic_mesh(),
        thermal_mesh(),
        em3d_fdtd_cells(),
        photonics_ring_fsr(),
        experiment_monte_carlo(),
    ]
}

/// Backward-Euler RC step at `t = tau`: the error is first order in the step.
fn spice_rc_time_step() -> ConvergenceRecord {
    guarded("spice", "rc_step", "timeStep", || {
        let expected = 1.0 - (-1.0f64).exp();
        let mut values = Vec::new();
        let mut errors = Vec::new();
        for steps in [10usize, 20, 40, 80, 160, 320] {
            let step = RC_TAU / steps as f64;
            let circuit: Circuit = rc_step_circuit();
            let result = circuit
                .transient(step, RC_TAU)
                .map_err(|error| error.to_string())?;
            let trace = result.trace("out").map_err(|error| error.to_string())?;
            values.push(step);
            errors.push((trace[steps] - expected).abs());
        }
        Ok(converge(
            "spice",
            "rc_step",
            "timeStep",
            values,
            errors,
            Expectation::Order {
                low: 0.9,
                high: 1.1,
            },
            "backward Euler is first order at a fixed time",
        ))
    })
}

/// Ring FSR is a first-order compact-model result: adjacent exact resonance
/// orders are spaced `lambda^2/(n_g L) * m/(m+1)`, so the relative gap falls
/// as `1/m` (first order) as the ring radius grows.
fn photonics_ring_fsr() -> ConvergenceRecord {
    guarded("photonics", "ring_fsr", "ringRadius", || {
        let wavelength = 1.55e-6;
        let mut values = Vec::new();
        let mut errors = Vec::new();
        for radius in [10e-6, 40e-6, 160e-6, 640e-6] {
            let ring = Microring::new(radius, 4.0, 0.0, 0.2).map_err(|error| error.0)?;
            let fsr = ring.fsr_m(wavelength).map_err(|error| error.0)?;
            let resonances = ring
                .resonance_wavelengths(wavelength, 2)
                .map_err(|error| error.0)?;
            if resonances.len() != 2 {
                return Err("the ring must return two resonances".to_string());
            }
            values.push(radius);
            errors.push(((resonances[1] - resonances[0]) - fsr).abs() / fsr);
        }
        Ok(converge(
            "photonics",
            "ring_fsr",
            "ringRadius",
            values,
            errors,
            Expectation::Order {
                low: 0.8,
                high: 1.5,
            },
            "adjacent exact orders differ from the first-order FSR by 1/(m+1), with m proportional to the radius",
        ))
    })
}

fn parallel_plates(spacing: i64) -> ElectrostaticExtraction {
    let bounds = Rect::new(0, 0, 100, 300).unwrap();
    let layers = [DielectricLayer {
        z_bottom: 0,
        z_top: 300,
        relative_permittivity: 1.0,
    }];
    let conductors = [
        PexConductor {
            name: "bottom".to_string(),
            rect: Rect::new(0, 0, 100, 100).unwrap(),
            z: 100,
        },
        PexConductor {
            name: "top".to_string(),
            rect: Rect::new(0, 0, 100, 100).unwrap(),
            z: 110,
        },
    ];
    let options = ElectrostaticOptions {
        spacing: (spacing, spacing),
        unit_in_meters: 1e-6,
        ..ElectrostaticOptions::default()
    };
    extract_electrostatic(bounds, &layers, &conductors, &options).unwrap()
}

/// 2.5D electrostatic extraction of parallel plates against `eps0 A / d`.
fn pex_electrostatic_mesh() -> ConvergenceRecord {
    guarded("pex", "parallel_plate_capacitance", "meshSpacing", || {
        let analytic = EPS0 * (100.0e-6 * 100.0e-6) / 10.0e-6;
        let mut values = Vec::new();
        let mut errors = Vec::new();
        for spacing in [8i64, 4, 2, 1] {
            let mutual = -parallel_plates(spacing).capacitance.mutual(0, 1);
            values.push(spacing as f64);
            errors.push((mutual - analytic).abs() / analytic);
        }
        Ok(converge(
            "pex",
            "parallel_plate_capacitance",
            "meshSpacing",
            values,
            errors,
            Expectation::Plateau {
                from: 0,
                slack: 1.05,
                floor: 1e-9,
            },
            "the uniform field between full-width plates is reproduced up to fringing and CG tolerance",
        ))
    })
}

/// Thermal slab against `t/(kA)`: interface-aligned grid, so refinement only
/// tightens the residual (the same documented plateau as the thermal tests).
fn thermal_mesh() -> ConvergenceRecord {
    guarded("thermal", "slab_resistance", "meshSpacing", || {
        let stack = thermal_slab_stack();
        let sources = thermal_slab_sources();
        let expected = sources[0].power_w * thermal_slab_resistance();
        let mut values = Vec::new();
        let mut errors = Vec::new();
        for spacing in [40i64, 20, 10, 5] {
            let result = thermal_solver(spacing)
                .steady(&stack, &sources)
                .map_err(|error| error.0)?;
            values.push(spacing as f64);
            errors.push((result.max_rise - expected).abs() / expected);
        }
        Ok(converge(
            "thermal",
            "slab_resistance",
            "meshSpacing",
            values,
            errors,
            Expectation::Plateau {
                from: 0,
                slack: 1.05,
                floor: 1e-9,
            },
            "the grid is interface-aligned and the 1D slab solution is mesh-exact up to CG tolerance",
        ))
    })
}

/// Delay in samples between two probes by cross-correlation around the
/// expected delay, with parabolic interpolation of the correlation peak.
fn group_delay(first: &[f64], second: &[f64], expected: f64) -> f64 {
    let low = ((expected * 0.8) as usize).max(1);
    let high = (((expected * 1.2) as usize) + 1).min(first.len().saturating_sub(2));
    let correlation = |delay: usize| -> f64 {
        (0..first.len() - delay)
            .map(|n| first[n] * second[n + delay])
            .sum()
    };
    let mut best = low;
    for delay in low..=high {
        if correlation(delay) > correlation(best) {
            best = delay;
        }
    }
    let left = correlation(best - 1);
    let center = correlation(best);
    let right = correlation(best + 1);
    let denominator = left - 2.0 * center + right;
    let offset = if denominator == 0.0 {
        0.0
    } else {
        (0.5 * (left - right) / denominator).clamp(-0.5, 0.5)
    };
    best as f64 + offset
}

/// FDTD cells per wavelength: halving the cell size quarters the numerical
/// dispersion error (second order).
fn em3d_fdtd_cells() -> ConvergenceRecord {
    guarded("em3d", "vacuum_wave_speed", "fdtdCells", || {
        let mut values = Vec::new();
        let mut errors = Vec::new();
        for nx in [160usize, 320, 640] {
            let length = 640.0;
            let spacing = length / nx as f64;
            let boundaries = Boundaries {
                x: Boundary::Pec,
                y: Boundary::Periodic,
                z: Boundary::Periodic,
            };
            let mut solver = Em3dSolver::new(&Em3dOptions {
                grid: (nx, 4, 4),
                spacing,
                courant: 0.5,
                boundaries,
            })
            .map_err(|error| error.0)?;
            let frequency = C0 / 20.0;
            let index = |position: f64| (position / spacing).round() as usize;
            let source = Em3dSource {
                component: FieldComponent::Ey,
                position: (index(20.0), 2, 2),
                amplitude: 1.0,
                frequency,
            };
            let probes = [(index(120.0), 2, 2), (index(520.0), 2, 2)];
            // A fixed physical duration of 780 length units at speed c.
            let steps = (780.0 / (C0 * solver.dt())).round() as usize;
            let run =
                run_em3d(&mut solver, steps, Some(&source), &probes).map_err(|error| error.0)?;
            let delay = group_delay(
                run.probes[0].series(FieldComponent::Ey),
                run.probes[1].series(FieldComponent::Ey),
                400.0 / (C0 * run.dt),
            );
            let speed = 400.0 / (delay * run.dt);
            values.push(nx as f64);
            errors.push((speed - C0).abs() / C0);
        }
        Ok(converge(
            "em3d",
            "vacuum_wave_speed",
            "fdtdCells",
            values,
            errors,
            Expectation::Order {
                low: 1.5,
                high: 2.5,
            },
            "Yee dispersion is second order in the cell size at fixed physical length",
        ))
    })
}

/// Monte Carlo standard error: the RMS deviation of the sample mean over 128
/// seeds falls as `N^-1/2`.
fn experiment_monte_carlo() -> ConvergenceRecord {
    guarded("experiment", "normal_mean", "sampleCount", || {
        let mut values = Vec::new();
        let mut errors = Vec::new();
        for samples in [256usize, 1024, 4096, 16384] {
            let mut sum_squares = 0.0;
            for seed in 1..=128u64 {
                let experiment = MonteCarlo {
                    seed,
                    samples,
                    variations: vec![Variation {
                        parameter: "VTH0".to_string(),
                        distribution: Distribution::Normal {
                            mean: 0.5,
                            stddev: 0.02,
                        },
                    }],
                };
                let draws = experiment.samples();
                let mean = draws.iter().map(|draw| draw["VTH0"]).sum::<f64>() / draws.len() as f64;
                sum_squares += (mean - 0.5).powi(2);
            }
            values.push(samples as f64);
            errors.push((sum_squares / 128.0).sqrt());
        }
        Ok(converge(
            "experiment",
            "normal_mean",
            "sampleCount",
            values,
            errors,
            Expectation::Order {
                low: 0.35,
                high: 0.65,
            },
            "the standard error of a Monte Carlo mean scales as N^-1/2",
        ))
    })
}
