//! Source-breakpoint-aware timestepping (issue #33 remainder).
//!
//! Fixed-step runs land internal integration steps exactly on PWL kinks and
//! pulse edges while still emitting samples on the fixed output grid; the
//! adaptive run clamps each proposed step to the next breakpoint before the
//! attempt, with LTE acceptance unchanged.

use icstudio_spice::{AdaptiveOptions, Circuit, Waveform};

/// RC low-pass with `tau` from R and C and a waveform-driven input.
fn rc_lowpass(waveform: Waveform) -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_waveform("V1", input, ground, waveform);
    // tau = 10 kohm * 1 nF = 10 us, ten times the 1 us from the kink at 5 us
    // to the 6 us sample. With a 2 us step straddling the 5 us edge, one
    // backward-Euler step of 2 us against a 1 V input gives
    // (h/tau) / (1 + h/tau) = 0.2 / 1.2 = 0.167 at 6 us, far from the exact
    // 1 - exp(-1us/tau) = 0.0952; landing on the edge first reduces the
    // error to the ordinary 1 us backward-Euler error (~0.004). A tau
    // comparable to the step would let the backward-Euler error itself
    // swamp the straddle error, so tau is chosen ten times the step to the
    // sample instead.
    circuit.resistor("R1", input, output, 10_000.0);
    circuit.capacitor("C1", output, ground, 1e-9);
    circuit
}

/// Exact capacitor voltage at 6 us for a 0 -> 1 V step at 5 us into
/// `tau = 10 us`.
fn exact_at_6us() -> f64 {
    let ratio: f64 = -(6e-6 - 5e-6) / 10e-6;
    1.0 - ratio.exp()
}

/// Asserts a fixed-step run kept its output grid and meets the analytic
/// value at 6 us within `tolerance` (the straddling-step value 0.167,
/// ~0.072 away from exact, would violate it).
fn assert_fixed_step_lands_on_edge(solution: &icstudio_spice::TransientSolution) {
    let expected_grid = [0.0, 2e-6, 4e-6, 6e-6, 8e-6, 10e-6];
    assert_eq!(solution.times.len(), expected_grid.len());
    for (&actual, &expected) in solution.times.iter().zip(&expected_grid) {
        assert!(
            (actual - expected).abs() < 1e-18,
            "fixed-step samples stay on the output grid: {actual} vs {expected}"
        );
    }
    let expected = exact_at_6us();
    let actual = solution.traces["out"][3];
    assert!(
        (actual - expected).abs() < 0.02,
        "v_C(6us): expected {expected}, got {actual}"
    );
}

#[test]
fn pwl_step_edge_is_not_straddled_by_a_coarse_fixed_step() {
    // A 0 -> 1 V step at 5 us: a 1 ps transition segment keeps the table
    // strictly increasing while remaining an edge for every practical
    // purpose (its own 1 ps integration step moves the capacitor by
    // ~1e-7 V).
    let wave = Waveform::pwl(vec![
        (0.0, 0.0),
        (5e-6, 0.0),
        (5e-6 + 1e-12, 1.0),
        (10e-6, 1.0),
    ])
    .unwrap();
    let circuit = rc_lowpass(wave);
    let solution = circuit.transient(2e-6, 10e-6).unwrap();
    assert_fixed_step_lands_on_edge(&solution);
}

#[test]
fn pulse_edge_is_not_straddled_by_a_coarse_fixed_step() {
    // A 0.1 us rise starting at the 5 us delay: the finite rise is the pulse
    // analogue of the PWL transition segment above (a zero rise would stamp
    // the post-edge value over the whole preceding backward-Euler segment).
    // The exact response to this ramp at 6 us is within ~0.005 V of the
    // ideal-step value, well inside the asserted tolerance.
    let circuit = rc_lowpass(Waveform::Pulse {
        initial: 0.0,
        pulsed: 1.0,
        delay: 5e-6,
        rise: 0.1e-6,
        fall: 0.1e-6,
        width: 10e-6,
        period: 0.0,
    });
    let solution = circuit.transient(2e-6, 10e-6).unwrap();
    assert_fixed_step_lands_on_edge(&solution);
}

#[test]
fn adaptive_transient_converges_across_a_pwl_kink() {
    // 0 until 5 us, then a ramp to 1 V at 10 us: a slope kink at 5 us.
    let wave = Waveform::pwl(vec![(0.0, 0.0), (5e-6, 0.0), (10e-6, 1.0)]).unwrap();
    let circuit = rc_lowpass(wave);
    let options = AdaptiveOptions {
        max_step: 2e-6,
        ..AdaptiveOptions::default()
    };
    let solution = circuit.transient_adaptive(2e-6, 10e-6, options).unwrap();

    assert!(solution.accepted > 0, "no accepted adaptive steps");
    assert_eq!(*solution.times.last().unwrap(), 10e-6);
    assert!(
        solution.times.contains(&5e-6),
        "adaptive axis does not land on the 5 us kink: {:?}",
        solution.times
    );
    // Exact ramp response after the kink, tau = 10 us, slope a = 1 V / 5 us:
    // v_C(10us) = a * (5us - tau * (1 - exp(-5us/tau))).
    let tau: f64 = 10e-6;
    let elapsed: f64 = 5e-6;
    let decay: f64 = (-elapsed / tau).exp();
    let expected = (1.0 / 5e-6) * (elapsed - tau * (1.0 - decay));
    let actual = *solution.trace("out").unwrap().last().unwrap();
    assert!(
        (actual - expected).abs() < 0.02,
        "adaptive v_C(10us): expected {expected}, got {actual}"
    );
}
