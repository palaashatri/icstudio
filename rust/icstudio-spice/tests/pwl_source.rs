//! Piecewise-linear (PWL) sources: evaluation, operating point, and
//! fixed-step and adaptive transient behaviour (issue #33 remainder).
//!
//! Evaluation follows standard SPICE PWL semantics: linear interpolation
//! between points, the first value held before the first point, and the
//! last value held after the last point. The operating point uses the
//! value at `t = 0`; transients stamp the interpolated value at each
//! step end.

use std::collections::BTreeMap;

use icstudio_netlist::SpiceParser;
use icstudio_spice::{Circuit, Waveform, from_netlist};

fn close(actual: f64, expected: f64, what: &str) {
    assert!(
        (actual - expected).abs() <= 1e-9 * expected.abs().max(1.0),
        "{what}: expected {expected}, got {actual}"
    );
}

#[test]
fn pwl_evaluation_interpolates_and_holds() {
    let wave = Waveform::pwl(vec![(0.0, 0.0), (1e-9, 2.0), (3e-9, 2.0), (4e-9, -1.0)]).unwrap();
    // Before the first point: hold the first value.
    close(wave.value(-1e-9), 0.0, "before first");
    // Exact point times.
    close(wave.value(0.0), 0.0, "first point");
    close(wave.value(1e-9), 2.0, "second point");
    close(wave.value(3e-9), 2.0, "third point");
    close(wave.value(4e-9), -1.0, "last point");
    // Mid-segment linear interpolation.
    close(wave.value(0.5e-9), 1.0, "rising segment midpoint");
    close(wave.value(2e-9), 2.0, "plateau segment");
    close(wave.value(3.5e-9), 0.5, "falling segment midpoint");
    // After the last point: hold the last value.
    close(wave.value(100e-9), -1.0, "after last");
}

#[test]
fn pwl_holds_first_value_before_a_late_first_point() {
    let wave = Waveform::pwl(vec![(1e-9, 5.0), (2e-9, 6.0)]).unwrap();
    close(wave.value(0.0), 5.0, "t=0 before first point");
    close(wave.value(1.5e-9), 5.5, "midpoint");
}

#[test]
fn pwl_tables_are_validated() {
    // Fewer than two points.
    assert!(
        Waveform::pwl(vec![])
            .unwrap_err()
            .to_string()
            .contains("at least 2 points")
    );
    assert!(
        Waveform::pwl(vec![(0.0, 1.0)])
            .unwrap_err()
            .to_string()
            .contains("at least 2 points")
    );
    // Equal and decreasing times.
    assert!(
        Waveform::pwl(vec![(0.0, 0.0), (0.0, 1.0)])
            .unwrap_err()
            .to_string()
            .contains("strictly increasing")
    );
    assert!(
        Waveform::pwl(vec![(2e-9, 0.0), (1e-9, 1.0)])
            .unwrap_err()
            .to_string()
            .contains("strictly increasing")
    );
    // Non-finite time or value.
    assert!(
        Waveform::pwl(vec![(0.0, 0.0), (f64::NAN, 1.0)])
            .unwrap_err()
            .to_string()
            .contains("non-finite")
    );
    assert!(
        Waveform::pwl(vec![(0.0, 0.0), (1e-9, f64::INFINITY)])
            .unwrap_err()
            .to_string()
            .contains("non-finite")
    );
}

#[test]
fn operating_point_uses_the_t_zero_value() {
    // First point after t=0: the held first value is the OP value.
    let mut circuit = Circuit::new();
    let node = circuit.node("out");
    let ground = circuit.ground();
    circuit.resistor("R1", node, ground, 1000.0);
    circuit.voltage_waveform(
        "V1",
        node,
        ground,
        Waveform::pwl(vec![(1e-6, 2.0), (2e-6, 3.0)]).unwrap(),
    );
    close(
        circuit.operating_point().unwrap().voltage("out").unwrap(),
        2.0,
        "OP holds first value",
    );

    // t=0 bracketed by the points: the interpolated value is the OP value.
    let mut circuit = Circuit::new();
    let node = circuit.node("out");
    let ground = circuit.ground();
    circuit.resistor("R1", node, ground, 1000.0);
    circuit.voltage_waveform(
        "V1",
        node,
        ground,
        Waveform::pwl(vec![(-1e-6, -1.0), (1e-6, 1.0)]).unwrap(),
    );
    close(
        circuit.operating_point().unwrap().voltage("out").unwrap(),
        0.0,
        "OP interpolates at t=0",
    );

    // A PWL current source likewise seeds the OP with its t=0 value:
    // 1 mA into 1 kohm is 1 V.
    let mut circuit = Circuit::new();
    let node = circuit.node("out");
    let ground = circuit.ground();
    circuit.resistor("R1", node, ground, 1000.0);
    circuit.current_waveform(
        "I1",
        node,
        ground,
        Waveform::pwl(vec![(0.0, 1e-3), (1e-6, 2e-3)]).unwrap(),
    );
    close(
        circuit.operating_point().unwrap().voltage("out").unwrap(),
        1.0,
        "current OP at t=0",
    );
}

/// PWL current into a 1 kohm resistor: `v = i(t) * R` at every sample.
fn pwl_current_resistor() -> Circuit {
    let mut circuit = Circuit::new();
    let node = circuit.node("out");
    let ground = circuit.ground();
    circuit.resistor("R1", node, ground, 1000.0);
    circuit.current_waveform(
        "I1",
        node,
        ground,
        Waveform::pwl(vec![(0.0, 0.0), (1e-6, 1e-3), (2e-6, 1e-3), (3e-6, -1e-3)]).unwrap(),
    );
    circuit
}

/// The PWL current of [`pwl_current_resistor`] at `time`, by hand.
fn pwl_current_at(time: f64) -> f64 {
    // (0,0) -> (1us,1mA) -> (2us,1mA) -> (3us,-1mA), held after.
    if time <= 0.0 {
        0.0
    } else if time < 1e-6 {
        time / 1e-6 * 1e-3
    } else if time <= 2e-6 {
        1e-3
    } else if time < 3e-6 {
        1e-3 - (time - 2e-6) / 1e-6 * 2e-3
    } else {
        -1e-3
    }
}

#[test]
fn pwl_current_source_drives_a_resistor_in_transient() {
    let circuit = pwl_current_resistor();
    let solution = circuit.transient(0.25e-6, 4e-6).unwrap();
    let trace = &solution.traces["out"];
    assert_eq!(solution.times.len(), trace.len());
    for (index, &time) in solution.times.iter().enumerate() {
        close(
            trace[index],
            pwl_current_at(time) * 1000.0,
            &format!("v at {time:e} s"),
        );
    }
}

#[test]
fn pwl_current_source_drives_a_resistor_in_adaptive_transient() {
    let circuit = pwl_current_resistor();
    let solution = circuit
        .transient_adaptive(0.25e-6, 4e-6, icstudio_spice::AdaptiveOptions::default())
        .unwrap();
    assert!(solution.accepted > 0, "no accepted adaptive steps");
    close(*solution.times.last().unwrap(), 4e-6, "adaptive stop time");
    let trace = solution.trace("out").unwrap();
    assert_eq!(solution.times.len(), trace.len());
    for (index, &time) in solution.times.iter().enumerate() {
        // Algebraic circuit, so the trace is `i(t) * R` up to the Newton
        // solve tolerance the adaptive controller runs under.
        let expected = pwl_current_at(time) * 1000.0;
        assert!(
            (trace[index] - expected).abs() < 1e-6,
            "adaptive v at {time:e} s: expected {expected}, got {}",
            trace[index]
        );
    }
}

#[test]
fn pwl_voltage_ramp_into_rc_matches_the_analytic_solution() {
    // 0 -> 1 V ramp over 10 us into R=1k, C=1n (tau = 1 us). For a ramp
    // input of slope a starting from a discharged capacitor,
    // v_C(t) = a * (t - tau * (1 - exp(-t/tau))).
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "V1",
        input,
        ground,
        Waveform::pwl(vec![(0.0, 0.0), (10e-6, 1.0)]).unwrap(),
    );
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-9);

    let time_step = 5e-9;
    let solution = circuit.transient(time_step, 10e-6).unwrap();
    let tau = 1000.0 * 1e-9;
    let slope = 1.0 / 10e-6;
    for &target in &[2e-6, 5e-6, 10e-6] {
        let index = (target / time_step).round() as usize;
        close(solution.times[index], target, "sample time");
        let expected = slope * (target - tau * (1.0 - (-target / tau).exp()));
        let actual = solution.traces["out"][index];
        assert!(
            (actual - expected).abs() < 2e-3,
            "RC ramp at {target:e} s: expected {expected}, got {actual}"
        );
    }
}

#[test]
fn generic_netlist_pwl_voltage_source_is_bound_as_a_waveform() {
    // The binder's generic path: `Vname n+ n- PWL(...)` with no schematic
    // `waveform` parameter. (The structural SPICE parser keeps the
    // parenthesised literal as one token when it has no spaces.)
    let text = "PWL source\n.subckt top out 0\nV1 out 0 PWL(0,0,1u,1)\nR1 out 0 1k\n.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let circuit = from_netlist(&netlist, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    let solution = circuit.transient(0.25e-6, 2e-6).unwrap();
    let trace = &solution.traces["out"];
    for (index, &time) in solution.times.iter().enumerate() {
        let expected = if time >= 1e-6 { 1.0 } else { time / 1e-6 };
        close(
            trace[index],
            expected,
            &format!("netlist PWL v at {time:e} s"),
        );
    }
    // The operating point sees the t=0 value, 0.
    close(
        circuit.operating_point().unwrap().voltage("out").unwrap(),
        0.0,
        "netlist PWL OP",
    );
}

#[test]
fn dc_current_source_from_netlist_drives_a_resistor_at_op() {
    // Structural `I` device bound through the binder: 1 mA into 1 kohm
    // to ground is +1 V at the operating point (`v = iR`).
    let text = "DC current\n.subckt top out 0\nI1 out 0 1m\nR1 out 0 1k\n.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let circuit = from_netlist(&netlist, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    close(
        circuit.operating_point().unwrap().voltage("out").unwrap(),
        1.0,
        "DC current-source OP v=iR",
    );
}

#[test]
fn waveform_parameter_current_source_drives_a_resistor_in_transient() {
    // The schematic `waveform` parameter convention, on a structural
    // current source: `v = i(t) * R` with `i(t)` the PWL current.
    let text = "waveform current\n.subckt top out 0\n\
                I1 out 0 0 waveform=pwl:0,0,1u,1m,2u,1m,3u,-1m\nR1 out 0 1k\n.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let circuit = from_netlist(&netlist, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    let solution = circuit.transient(0.25e-6, 4e-6).unwrap();
    let trace = &solution.traces["out"];
    for (index, &time) in solution.times.iter().enumerate() {
        close(
            trace[index],
            pwl_current_at(time) * 1000.0,
            &format!("waveform-param PWL current v at {time:e} s"),
        );
    }
    // The operating point sees the t=0 current, 0.
    close(
        circuit.operating_point().unwrap().voltage("out").unwrap(),
        0.0,
        "waveform-param PWL current OP",
    );
}

#[test]
fn generic_netlist_pwl_current_source_is_bound_as_a_waveform() {
    // The binder's generic path for `I`: `Iname n+ n- PWL(...)` (single
    // token, no spaces) with no schematic `waveform` parameter.
    let text = "PWL current\n.subckt top out 0\nI1 out 0 PWL(0,0,1u,1m,2u,1m,3u,-1m)\nR1 out 0 1k\n.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let circuit = from_netlist(&netlist, &BTreeMap::new(), &BTreeMap::new()).unwrap();
    let solution = circuit.transient(0.25e-6, 4e-6).unwrap();
    let trace = &solution.traces["out"];
    for (index, &time) in solution.times.iter().enumerate() {
        close(
            trace[index],
            pwl_current_at(time) * 1000.0,
            &format!("netlist PWL current v at {time:e} s"),
        );
    }
    close(
        circuit.operating_point().unwrap().voltage("out").unwrap(),
        0.0,
        "netlist PWL current OP",
    );
}
