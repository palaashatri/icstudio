//! Analytic acceptance tests for the two-port S-parameter engine: series
//! resistor and pi attenuator against closed-form ABCD conversion, ideal thru,
//! matched load, open, and reciprocity.

use icstudio_spice::{Circuit, Complex};

/// Relative comparison with an absolute floor for expected zeros.
fn close(actual: Complex, expected: Complex, relative: f64, label: &str) {
    let scale = expected.magnitude().max(1e-6);
    let error = (actual - expected).magnitude();
    assert!(
        error <= relative * scale,
        "{label}: expected {expected:?}, got {actual:?} (error {error})"
    );
}

/// ABCD to S for equal real reference impedance `z0`.
fn abcd_to_s(a: f64, b: f64, c: f64, d: f64, z0: f64) -> (Complex, Complex, Complex, Complex) {
    let denominator = a + b / z0 + c * z0 + d;
    (
        Complex::real((a + b / z0 - c * z0 - d) / denominator),
        Complex::real(2.0 / denominator),
        Complex::real(2.0 * (a * d - b * c) / denominator),
        Complex::real((-a + b / z0 - c * z0 + d) / denominator),
    )
}

#[test]
fn series_resistor_matches_the_closed_form() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.resistor("R1", input, output, 50.0);

    let z0 = 50.0;
    let sparams = circuit
        .sparameters((input, ground), (output, ground), z0, 1e3, 1e6, 5)
        .unwrap();
    assert_eq!(sparams.points(), 5);
    assert_eq!(sparams.frequencies[0], 1e3);
    assert_eq!(sparams.frequencies[4], 1e6);
    // Series impedance Z: S11 = S22 = Z/(Z+2z0), S21 = S12 = 2z0/(Z+2z0).
    let (s11, s21, s12, s22) = abcd_to_s(1.0, 50.0, 0.0, 1.0, z0);
    for index in 0..5 {
        close(sparams.s11[index], s11, 1e-3, "series S11");
        close(sparams.s22[index], s22, 1e-3, "series S22");
        close(sparams.s21[index], s21, 1e-3, "series S21");
        close(sparams.s12[index], s12, 1e-3, "series S12");
    }
    // A 50 ohm series resistor in 50 ohm is exactly 1/3 and 2/3.
    close(sparams.s11[0], Complex::real(1.0 / 3.0), 1e-9, "S11 = 1/3");
    close(sparams.s21[0], Complex::real(2.0 / 3.0), 1e-9, "S21 = 2/3");
}

#[test]
fn pi_attenuator_matches_the_closed_form() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    // Shunt 100, series 20, shunt 100.
    circuit.resistor("R1", input, ground, 100.0);
    circuit.resistor("RS", input, output, 20.0);
    circuit.resistor("R2", output, ground, 100.0);

    let z0 = 50.0;
    let sparams = circuit
        .sparameters((input, ground), (output, ground), z0, 1e3, 1e6, 4)
        .unwrap();
    // Cascaded ABCD: shunt Y1, series Z, shunt Y2.
    let (y1, z, y2) = (1.0 / 100.0, 20.0, 1.0 / 100.0);
    let a = 1.0 + z * y2;
    let b = z;
    let c = y1 + y2 + z * y1 * y2;
    let d = 1.0 + z * y1;
    let (s11, s21, s12, s22) = abcd_to_s(a, b, c, d, z0);
    for index in 0..4 {
        close(sparams.s11[index], s11, 1e-3, "pi S11");
        close(sparams.s22[index], s22, 1e-3, "pi S22");
        close(sparams.s21[index], s21, 1e-3, "pi S21");
        close(sparams.s12[index], s12, 1e-3, "pi S12");
    }
    // A symmetric pi network reflects alike at both ports.
    close(sparams.s11[2], sparams.s22[2], 1e-12, "pi symmetry");
}

#[test]
fn ideal_thru_is_transparent() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    // Zero-volt ideal source: a perfect thru at every frequency.
    circuit.voltage_source("THRU", input, output, 0.0);

    let sparams = circuit
        .sparameters((input, ground), (output, ground), 50.0, 1e3, 1e9, 3)
        .unwrap();
    for index in 0..3 {
        close(sparams.s21[index], Complex::real(1.0), 1e-9, "thru S21");
        close(sparams.s11[index], Complex::ZERO, 1e-9, "thru S11");
        close(sparams.s22[index], Complex::ZERO, 1e-9, "thru S22");
    }
    // A lossless thru is unitary: S^H S = I.
    assert!(sparams.unitarity_error() < 1e-12, "{sparams:?}");
}

#[test]
fn matched_load_has_zero_reflection() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.resistor("RL", input, ground, 50.0);

    let sparams = circuit
        .sparameters((input, ground), (output, ground), 50.0, 1e3, 1e6, 2)
        .unwrap();
    for reflection in &sparams.s11 {
        close(*reflection, Complex::ZERO, 1e-9, "matched S11");
    }
}

#[test]
fn open_has_unity_reflection() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();

    let sparams = circuit
        .sparameters((input, ground), (output, ground), 50.0, 1e3, 1e6, 2)
        .unwrap();
    for index in 0..2 {
        close(sparams.s11[index], Complex::real(1.0), 1e-9, "open S11");
        close(sparams.s21[index], Complex::ZERO, 1e-9, "open S21");
    }
}

#[test]
fn passive_network_is_reciprocal() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.resistor("R1", input, ground, 30.0);
    circuit.resistor("RS", input, output, 70.0);
    circuit.resistor("R2", output, ground, 110.0);

    let sparams = circuit
        .sparameters((input, ground), (output, ground), 50.0, 1e3, 1e6, 6)
        .unwrap();
    assert!(sparams.reciprocity_error() < 1e-12, "{sparams:?}");
    for index in 0..6 {
        close(sparams.s21[index], sparams.s12[index], 1e-12, "reciprocity");
    }
}

#[test]
fn malformed_ports_and_impedances_are_rejected() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.resistor("R1", input, output, 50.0);

    // Non-positive or non-finite reference impedance.
    assert!(
        circuit
            .sparameters((input, ground), (output, ground), 0.0, 1e3, 1e6, 2)
            .is_err()
    );
    assert!(
        circuit
            .sparameters((input, ground), (output, ground), f64::NAN, 1e3, 1e6, 2)
            .is_err()
    );
    // A port with identical terminals, an unknown node, or duplicate ports.
    assert!(
        circuit
            .sparameters((input, input), (output, ground), 50.0, 1e3, 1e6, 2)
            .is_err()
    );
    assert!(
        circuit
            .sparameters((input, 999), (output, ground), 50.0, 1e3, 1e6, 2)
            .is_err()
    );
    assert!(
        circuit
            .sparameters((input, ground), (input, ground), 50.0, 1e3, 1e6, 2)
            .is_err()
    );
    // Bad sweep.
    assert!(
        circuit
            .sparameters((input, ground), (output, ground), 50.0, 1e6, 1e3, 2)
            .is_err()
    );
    assert!(
        circuit
            .sparameters((input, ground), (output, ground), 50.0, 1e3, 1e6, 0)
            .is_err()
    );
}
