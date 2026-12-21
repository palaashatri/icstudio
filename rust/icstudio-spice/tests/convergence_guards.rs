//! Convergence guards: non-finite Newton iterates never pass the accuracy
//! gate, and fixed-step transient / AMS grids land exactly on `tstop`
//! with a shortened final interval (SPICE semantics), while exactly
//! divisible grids keep their historic sample count.

use std::collections::BTreeMap;

use icstudio_spice::{AccuracyMode, AmsBridge, AmsDirection, Circuit, DigitalCircuit, ams_cosim};

/// RC step circuit: `tau = 100 us` (100 kohm into 1 nF), unit step at 0.
const TAU: f64 = 1e-4;

fn rc_step() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, 0.0, 0.0, 10.0, 20.0);
    circuit.resistor("R1", input, output, 100_000.0);
    circuit.capacitor("C1", output, ground, 1e-9);
    circuit
}

/// Exact analytic RC step response at `time`.
fn exact(time: f64) -> f64 {
    1.0 - (-time / TAU).exp()
}

/// Backward-Euler response after `intervals` of the given sizes: the
/// engine's capacitor companion is backward Euler, so each interval
/// multiplies the remaining error by `1 / (1 + dt / tau)`.
fn backward_euler(intervals: &[f64]) -> f64 {
    let mut remaining = 1.0f64;
    for &dt in intervals {
        remaining /= 1.0 + dt / TAU;
    }
    1.0 - remaining
}

#[test]
fn converged_rejects_non_finite_delta_or_scale() {
    for mode in AccuracyMode::ALL {
        let settings = mode.settings();
        for is_voltage in [true, false] {
            // The probe-verified hole: inf <= inf used to pass.
            assert!(
                !settings.converged(f64::INFINITY, f64::INFINITY, is_voltage),
                "{mode}: converged(inf, inf) must be false"
            );
            assert!(
                !settings.converged(0.0, f64::INFINITY, is_voltage),
                "{mode}: an infinite scale must not pass"
            );
            assert!(
                !settings.converged(f64::INFINITY, 1.0, is_voltage),
                "{mode}: an infinite delta must not pass"
            );
            assert!(
                !settings.converged(f64::NAN, 1.0, is_voltage),
                "{mode}: a NaN delta must not pass"
            );
            assert!(
                !settings.converged(1.0, f64::NAN, is_voltage),
                "{mode}: a NaN scale must not pass"
            );
        }
        // Finite behaviour is unchanged (the pre-existing accuracy tests
        // pin the exact tolerances; these pin the boundary after the
        // finiteness guard).
        assert!(settings.converged(0.0, 0.0, true));
        assert!(settings.converged(settings.vntol, 0.0, true));
        assert!(!settings.converged(f64::INFINITY, 0.0, true));
    }
}

#[test]
fn fixed_step_transient_lands_exactly_on_stop_with_shortened_final_step() {
    // Audit probe: step 3 us, stop 10 us. Rounding gave 3 intervals
    // ending at 9 us; the fix emits 3/6/9 us plus the exact 10 us stop
    // with a shortened 1 us final interval.
    let circuit = rc_step();
    let result = circuit.transient(3e-6, 10e-6).unwrap();
    println!(
        "tran(3e-6, 10e-6) times={:?} last={:?}",
        result.times,
        result.times.last()
    );
    assert_eq!(result.times, vec![0.0, 3e-6, 6e-6, 9e-6, 10e-6]);
    assert_eq!(*result.times.last().unwrap(), 10e-6);
    let out = result.trace("out").unwrap();
    assert_eq!(out.len(), result.times.len());
    let expected = backward_euler(&[3e-6, 3e-6, 3e-6, 1e-6]);
    let analytic = exact(10e-6);
    println!(
        "tran final out={} backward_euler={expected} analytic={analytic}",
        out[4]
    );
    assert!(
        (out[4] - expected).abs() < 1e-9,
        "final partial step must use dt = 1 us: got {}, BE {}",
        out[4],
        expected
    );
    assert!(
        (out[4] - analytic).abs() < 0.005,
        "final value {} vs analytic RC at stop {}",
        out[4],
        analytic
    );
}

#[test]
fn fixed_step_transient_step_larger_than_stop_is_one_exact_interval() {
    // Swapped audit-probe reading: step 10 us, stop 3 us. Rounding gave
    // zero steps (an error); the fix is one interval of exactly 3 us.
    let circuit = rc_step();
    let result = circuit.transient(10e-6, 3e-6).unwrap();
    println!("tran(10e-6, 3e-6) times={:?}", result.times);
    assert_eq!(result.times, vec![0.0, 3e-6]);
    let out = result.trace("out").unwrap();
    let expected = backward_euler(&[3e-6]);
    assert!(
        (out[1] - expected).abs() < 1e-9,
        "single interval must use dt = stop: got {}, BE {}",
        out[1],
        expected
    );
    assert!((out[1] - exact(3e-6)).abs() < 0.005);
}

#[test]
fn fixed_step_transient_exactly_divisible_grid_is_unchanged() {
    let circuit = rc_step();
    let result = circuit.transient(2e-6, 10e-6).unwrap();
    assert_eq!(result.times.len(), 6, "times={:?}", result.times);
    assert_eq!(*result.times.last().unwrap(), 10e-6);
    for (index, &time) in result.times.iter().enumerate() {
        let expected = index as f64 * 2e-6;
        assert!(
            (time - expected).abs() <= 1e-18,
            "grid point {index}: {time} vs {expected}"
        );
    }
}

#[test]
fn ams_lands_exactly_on_stop_with_shortened_final_step() {
    let circuit = rc_step();
    let digital =
        DigitalCircuit::parse("circuit sense\ninput a\noutput y\ngate g1 buf y a\n").unwrap();
    let bridges = vec![AmsBridge {
        analog_node: "in".to_string(),
        digital_net: "a".to_string(),
        direction: AmsDirection::A2d,
        threshold: 0.5,
        low: 0.0,
        high: 1.0,
    }];
    let result = ams_cosim(&circuit, &digital, &bridges, 3e-6, 10e-6, BTreeMap::new()).unwrap();
    println!(
        "ams(3e-6, 10e-6) times={:?} sync_points={}",
        result.analog.times, result.sync_points
    );
    assert_eq!(result.analog.times, vec![0.0, 3e-6, 6e-6, 9e-6, 10e-6]);
    assert_eq!(*result.analog.times.last().unwrap(), 10e-6);
    assert_eq!(result.sync_points, 4);
    let out = result.analog.trace("out").unwrap();
    assert_eq!(out.len(), result.analog.times.len());
    let expected = backward_euler(&[3e-6, 3e-6, 3e-6, 1e-6]);
    assert!(
        (out[4] - expected).abs() < 1e-9,
        "AMS final partial step must use dt = 1 us: got {}, BE {}",
        out[4],
        expected
    );
    assert!((out[4] - exact(10e-6)).abs() < 0.005);
    // The A2D sample at the first step (3 us) already reads the 1 V
    // input, and no digital event is stamped past the stop.
    let a = result.digital.transitions("a");
    assert!(!a.is_empty(), "expected an A2D transition");
    assert!(a.iter().all(|(time, _)| *time <= 10e-6), "{a:?}");
}

#[test]
fn ams_step_larger_than_stop_is_one_exact_interval() {
    let circuit = rc_step();
    let digital =
        DigitalCircuit::parse("circuit sense\ninput a\noutput y\ngate g1 buf y a\n").unwrap();
    let result = ams_cosim(&circuit, &digital, &[], 10e-6, 3e-6, BTreeMap::new()).unwrap();
    println!("ams(10e-6, 3e-6) times={:?}", result.analog.times);
    assert_eq!(result.analog.times, vec![0.0, 3e-6]);
    let out = result.analog.trace("out").unwrap();
    let expected = backward_euler(&[3e-6]);
    assert!(
        (out[1] - expected).abs() < 1e-9,
        "AMS single interval must use dt = stop: got {}, BE {}",
        out[1],
        expected
    );
}
