//! Adaptive backward-Euler transient: LTE step control against analytic RC
//! responses, tolerance and step-bound behaviour, and honest failure modes.

use icstudio_spice::{AdaptiveOptions, AdaptiveTransientSolution, Circuit};

const TAU: f64 = 1e-3;

/// RC low-pass: a unit step through 1 k into 1 uF (tau = 1 ms).
fn rc_step() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, 0.0, 0.0, 10.0, 20.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);
    circuit
}

fn options(reltol: f64) -> AdaptiveOptions {
    AdaptiveOptions {
        reltol,
        vntol: 1e-6,
        abstol: 1e-9,
        min_step: 1e-9,
        max_step: TAU / 4.0,
        max_steps: 100_000,
    }
}

/// Worst `|v - (1 - e^{-t/tau})| / max(exact, 0.01)` over the accepted points:
/// a 1 percent band of the full swing, so points where the exact response is
/// still near zero do not demand an absurd relative accuracy.
fn rc_step_worst_relative_error(solution: &AdaptiveTransientSolution) -> f64 {
    let trace = solution.trace("out").unwrap();
    let mut worst: f64 = 0.0;
    for (&time, &value) in solution.times.iter().zip(trace) {
        if time == 0.0 {
            continue;
        }
        let exact = 1.0 - (-time / TAU).exp();
        worst = worst.max((value - exact).abs() / exact.max(0.01));
    }
    worst
}

/// Every run's time axis strictly increases and ends exactly on `stop`.
fn assert_time_axis(solution: &AdaptiveTransientSolution, stop: f64) {
    assert!(solution.times.windows(2).all(|pair| pair[1] > pair[0]));
    assert_eq!(*solution.times.last().unwrap(), stop);
    for trace in solution.traces.values() {
        assert_eq!(trace.len(), solution.times.len());
    }
}

/// Exact node voltages `(mid, out)` of the two-node RC ladder at `time` after a
/// unit step at `t = 0`, from the closed-form 2x2 matrix exponential
/// `v(t) = v_ss + e^{Mt} (-v_ss)` with `M = -C^-1 G` (Cayley-Hamilton form for
/// the distinct real eigenvalues of this overdamped network).
fn stiff_reference(time: f64, r1: f64, r2: f64, c1: f64, c2: f64) -> (f64, f64) {
    let g1 = 1.0 / r1;
    let g2 = 1.0 / r2;
    let g = [[g1 + g2, -g2], [-g2, g2]];
    let b = [g1, 0.0];
    let det = g[0][0] * g[1][1] - g[0][1] * g[1][0];
    let steady = [
        (g[1][1] * b[0] - g[0][1] * b[1]) / det,
        (g[0][0] * b[1] - g[1][0] * b[0]) / det,
    ];
    let m = [
        [-g[0][0] / c1, -g[0][1] / c1],
        [-g[1][0] / c2, -g[1][1] / c2],
    ];
    let trace = m[0][0] + m[1][1];
    let det_m = m[0][0] * m[1][1] - m[0][1] * m[1][0];
    let disc = (trace * trace - 4.0 * det_m).max(0.0).sqrt();
    let lambda1 = (trace + disc) / 2.0;
    let lambda2 = (trace - disc) / 2.0;
    let e1 = (lambda1 * time).exp();
    let e2 = (lambda2 * time).exp();
    // e^{Mt} = (e1 (M - lambda2 I) - e2 (M - lambda1 I)) / (lambda1 - lambda2).
    let mut exp = [[0.0; 2]; 2];
    for row in 0..2 {
        for column in 0..2 {
            let i = if row == column { 1.0 } else { 0.0 };
            exp[row][column] = (e1 * (m[row][column] - lambda2 * i)
                - e2 * (m[row][column] - lambda1 * i))
                / (lambda1 - lambda2);
        }
    }
    let start = [-steady[0], -steady[1]];
    (
        steady[0] + exp[0][0] * start[0] + exp[0][1] * start[1],
        steady[1] + exp[1][0] * start[0] + exp[1][1] * start[1],
    )
}

#[test]
fn rc_step_tracks_the_analytic_exponential_with_fewer_points_than_a_fine_fixed_run() {
    let circuit = rc_step();
    let stop = 5.0 * TAU;
    let adaptive = circuit
        .transient_adaptive(TAU / 100.0, stop, options(1e-3))
        .unwrap();
    // Ten times smaller than the adaptive run's initial step.
    let fixed = circuit.transient(TAU / 1000.0, stop).unwrap();
    println!(
        "adaptive points={} (accepted={}, rejected={}) fixed points={}",
        adaptive.times.len(),
        adaptive.accepted,
        adaptive.rejected,
        fixed.times.len()
    );
    assert!(
        adaptive.times.len() < fixed.times.len(),
        "adaptive {} points vs fixed {} points",
        adaptive.times.len(),
        fixed.times.len()
    );
    let worst = rc_step_worst_relative_error(&adaptive);
    println!("adaptive worst relative error={worst:e}");
    assert!(worst <= 0.01, "worst relative error {worst}");
    assert_time_axis(&adaptive, stop);
}

#[test]
fn tighter_tolerance_accepts_more_steps() {
    let circuit = rc_step();
    let stop = 5.0 * TAU;
    let loose = circuit
        .transient_adaptive(TAU / 100.0, stop, options(1e-2))
        .unwrap();
    let tight = circuit
        .transient_adaptive(TAU / 100.0, stop, options(1e-4))
        .unwrap();
    println!(
        "loose accepted={} tight accepted={}",
        loose.accepted, tight.accepted
    );
    assert!(
        tight.accepted > loose.accepted,
        "tight {} vs loose {}",
        tight.accepted,
        loose.accepted
    );
}

#[test]
fn the_fast_transition_forces_at_least_one_rejection() {
    let circuit = rc_step();
    let solution = circuit
        .transient_adaptive(TAU / 50.0, TAU, options(1e-3))
        .unwrap();
    println!(
        "fast transition: accepted={} rejected={}",
        solution.accepted, solution.rejected
    );
    assert!(
        solution.rejected >= 1,
        "the controller never rejected a step"
    );
}

#[test]
fn stiff_rc_stays_bounded_and_matches_the_analytic_solution() {
    // Two time constants six decades apart: fast ~ R2*C1 = 1 us,
    // slow ~ (R1+R2)*C2 = 0.5 s.
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let middle = circuit.node("mid");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, 0.0, 0.0, 10.0, 20.0);
    circuit.resistor("R1", input, middle, 1.0e3);
    circuit.capacitor("C1", middle, ground, 1.0e-9);
    circuit.resistor("R2", middle, output, 1.0e3);
    circuit.capacitor("C2", output, ground, 2.5e-4);

    let options = AdaptiveOptions {
        reltol: 1e-3,
        vntol: 1e-6,
        abstol: 1e-9,
        min_step: 1e-12,
        max_step: 0.02,
        max_steps: 200_000,
    };
    let stop = 1.0;
    let solution = circuit.transient_adaptive(1e-7, stop, options).unwrap();
    println!(
        "stiff accepted={} rejected={} points={} min_h={:e} max_h={:e}",
        solution.accepted,
        solution.rejected,
        solution.times.len(),
        solution.min_step_used,
        solution.max_step_used
    );
    let middle_trace = solution.trace("mid").unwrap();
    let output_trace = solution.trace("out").unwrap();
    let mut worst_output: f64 = 0.0;
    let mut worst_middle_late: f64 = 0.0;
    for (index, &time) in solution.times.iter().enumerate() {
        if time == 0.0 {
            continue;
        }
        let (exact_middle, exact_output) = stiff_reference(time, 1e3, 1e3, 1e-9, 2.5e-4);
        worst_output = worst_output.max((output_trace[index] - exact_output).abs());
        if time > 1e-5 {
            // After the fast mode has died out the middle node follows the
            // slow response exactly.
            worst_middle_late = worst_middle_late.max((middle_trace[index] - exact_middle).abs());
        }
        // A passive RC driven by a unit step can never leave [0, 1].
        for value in [middle_trace[index], output_trace[index]] {
            assert!(value.is_finite(), "non-finite value at t={time}");
            assert!(
                (-1e-9..=1.0 + 1e-9).contains(&value),
                "unbounded value {value} at t={time}"
            );
        }
    }
    println!("stiff worst |out-exact|={worst_output:e} late |mid-exact|={worst_middle_late:e}");
    assert!(worst_output <= 0.01, "output error {worst_output}");
    assert!(
        worst_middle_late <= 0.01,
        "middle error {worst_middle_late}"
    );
    assert_time_axis(&solution, stop);
}

#[test]
fn controller_respects_the_min_and_max_step_bounds() {
    let circuit = rc_step();
    let options = options(1e-3);
    // Start above max_step: the first step must be clamped down.
    let stop = 5.0 * TAU;
    let solution = circuit
        .transient_adaptive(TAU / 10.0, stop, options)
        .unwrap();
    let steps: Vec<f64> = solution
        .times
        .windows(2)
        .map(|pair| pair[1] - pair[0])
        .collect();
    for (index, step) in steps.iter().enumerate() {
        assert!(
            *step <= options.max_step * (1.0 + 1e-12),
            "step {index} = {step:e} above max_step"
        );
        if index + 1 < steps.len() {
            assert!(
                *step >= options.min_step * (1.0 - 1e-12),
                "step {index} = {step:e} below min_step"
            );
        }
    }
    assert!(solution.max_step_used <= options.max_step);
    // Only the final landing step may fall below min_step.
    assert!(solution.min_step_used >= options.min_step.min(*steps.last().unwrap()));
    assert_time_axis(&solution, stop);
}

#[test]
fn a_step_that_cannot_meet_its_tolerance_at_min_step_errors() {
    let circuit = rc_step();
    let options = AdaptiveOptions {
        reltol: 1e-6,
        vntol: 1e-9,
        abstol: 1e-9,
        min_step: TAU / 50.0,
        max_step: TAU / 50.0,
        max_steps: 1000,
    };
    let error = circuit
        .transient_adaptive(TAU / 50.0, TAU, options)
        .expect_err("a step pinned at min_step cannot meet a 1e-6 LTE tolerance");
    println!("{error}");
    assert!(
        error.to_string().contains("minimum step"),
        "unexpected error: {error}"
    );
}

#[test]
fn spending_max_steps_errors_instead_of_looping() {
    let circuit = rc_step();
    let options = AdaptiveOptions {
        max_steps: 3,
        ..options(1e-6)
    };
    let error = circuit
        .transient_adaptive(TAU / 100.0, 5.0 * TAU, options)
        .expect_err("three attempts cannot cover five time constants");
    println!("{error}");
    assert!(
        error.to_string().contains("max_steps"),
        "unexpected error: {error}"
    );
}

#[test]
fn a_circuit_without_a_solution_returns_a_clear_error() {
    // Two ideal voltage sources forcing different values on one node: the MNA
    // system is inconsistent, so the run must fail instead of looping.
    let mut circuit = Circuit::new();
    let node = circuit.node("n");
    let ground = circuit.ground();
    circuit.voltage_source("V1", node, ground, 1.0);
    circuit.voltage_source("V2", node, ground, 2.0);
    let error = circuit
        .transient_adaptive(1e-6, 1e-3, AdaptiveOptions::default())
        .expect_err("an inconsistent circuit must error");
    println!("{error}");
    assert!(!error.to_string().is_empty());
}
