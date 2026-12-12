//! Canonical M2 circuit regressions: inverter, current mirror, differential
//! pair, and RLC filter, each checked against an analytic or physically
//! justified expectation derived from the device equations.
//!
//! * inverter: the DC switching point solves the square-law balance of the
//!   NMOS and PMOS currents and the output reaches both rails;
//! * current mirror: the diode-connected reference has a closed-form gate
//!   voltage and the output current copies it;
//! * differential pair: the differential gain equals `-gm Rd` with `gm`
//!   recovered from the operating point, and equal inputs give equal outputs;
//! * RLC filter: the resonant magnitude is `Q` and both half-power points sit
//!   at the analytic bandwidth `f0/Q`.

use std::collections::BTreeMap;
use std::f64::consts::PI;

use icstudio_netlist::SpiceParser;
use icstudio_spice::{Circuit, Complex, MosfetModel, from_netlist};

fn close(actual: f64, expected: f64, relative: f64, label: &str) {
    let tolerance = relative * expected.abs().max(1e-12);
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: expected {expected}, got {actual}"
    );
}

/// CMOS inverter in the same structural netlist the schematic netlister emits.
const INVERTER: &str = "CMOS inverter\n\
.subckt inv in out vdd vss\n\
M1 out in vdd vdd pmos w=1u l=1u\n\
M2 out in vss vss nmos w=1u l=1u\n\
.ends inv\n";

#[test]
fn inverter_switching_point_matches_the_square_law_and_reaches_both_rails() {
    let netlist = SpiceParser::parse(INVERTER).unwrap();
    let mut models = BTreeMap::new();
    models.insert("nmos".to_string(), MosfetModel::nmos(0.4, 1e-3));
    models.insert("pmos".to_string(), MosfetModel::pmos(0.4, 2e-3));
    let mut circuit = from_netlist(&netlist, &models, &BTreeMap::new()).unwrap();

    let vdd = circuit.node("vdd");
    let vss = circuit.node("vss");
    let input = circuit.node("in");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.voltage_source("VSS", vss, ground, 0.0);
    circuit.voltage_source("VIN", input, ground, 0.0);

    let sweep = circuit.dc_sweep("VIN", 0.0, 1.8, 0.001).unwrap();
    let output = |value: f64| {
        sweep
            .iter()
            .find(|(swept, _)| (*swept - value).abs() < 1e-9)
            .map(|(_, solution)| solution.voltage("out").unwrap())
            .unwrap()
    };

    // Output rails: the PMOS holds the output at VDD for a low input and the
    // NMOS pulls it to ground for a high input.
    let low_input = output(0.0);
    let high_input = output(1.8);
    assert!(low_input > 1.79, "low input output {low_input}");
    assert!(high_input < 0.01, "high input output {high_input}");
    // The transfer curve is monotonic.
    for pair in sweep.windows(2) {
        let (first, second) = (
            pair[0].1.voltage("out").unwrap(),
            pair[1].1.voltage("out").unwrap(),
        );
        assert!(second <= first + 1e-12, "{second} > {first}");
    }

    // Switching point: where Vout = Vin, both devices are saturated and
    //   kn (Vin - Vtn)^2 = kp (VDD - Vin - |Vtp|)^2
    // so Vin = (sqrt(kp)(VDD - |Vtp|) + sqrt(kn) Vtn) / (sqrt(kn) + sqrt(kp)).
    let (kn, kp): (f64, f64) = (1e-3, 2e-3);
    let analytic = (kp.sqrt() * (1.8 - 0.4) + kn.sqrt() * 0.4) / (kn.sqrt() + kp.sqrt());
    let mut crossing = None;
    for pair in sweep.windows(2) {
        let (x1, x2) = (pair[0].0, pair[1].0);
        let d1 = pair[0].1.voltage("out").unwrap() - x1;
        let d2 = pair[1].1.voltage("out").unwrap() - x2;
        if d1 > 0.0 && d2 <= 0.0 {
            crossing = Some(x1 + (x2 - x1) * d1 / (d1 - d2));
            break;
        }
    }
    let crossing = crossing.expect("transfer curve crosses Vout = Vin");
    close(crossing, analytic, 0.01, "inverter switching point");
}

#[test]
fn current_mirror_output_tracks_the_closed_form_reference() {
    let mut circuit = Circuit::new();
    let vdd_node = circuit.node("vdd");
    let gate = circuit.node("gate");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd_node, ground, 1.8);
    circuit.resistor("RREF", vdd_node, gate, 10_000.0);
    circuit.mosfet(
        "M1",
        gate,
        gate,
        ground,
        ground,
        1.0,
        1.0,
        MosfetModel::nmos(0.4, 1e-3),
    );
    circuit.resistor("RLOAD", vdd_node, output, 10_000.0);
    circuit.mosfet(
        "M2",
        output,
        gate,
        ground,
        ground,
        1.0,
        1.0,
        MosfetModel::nmos(0.4, 1e-3),
    );

    let point = circuit.operating_point().unwrap();
    let gate_voltage = point.voltage("gate").unwrap();
    let reference = (1.8 - gate_voltage) / 10_000.0;
    let copied = (1.8 - point.voltage("out").unwrap()) / 10_000.0;

    // The diode-connected reference satisfies
    //   beta/2 (Vgs - Vtn)^2 = (VDD - Vgs)/RREF,
    // whose physical root is Vgs = 0.3 + sqrt(0.29) V (~= 0.8385 V, ~= 96.15 uA).
    let analytic_gate = 0.3 + 0.29f64.sqrt();
    close(gate_voltage, analytic_gate, 1e-4, "mirror gate voltage");
    close(
        reference,
        (1.8 - analytic_gate) / 10_000.0,
        0.02,
        "reference current",
    );
    // Identical devices share Vgs, so the output copies the reference within 2%.
    close(copied, reference, 0.02, "mirrored current");
}

#[test]
fn differential_pair_gain_is_gm_times_rd_and_outputs_are_symmetric() {
    let mut circuit = Circuit::new();
    let vdd_node = circuit.node("vdd");
    let input_one = circuit.node("in1");
    let input_two = circuit.node("in2");
    let tail = circuit.node("tail");
    let output_one = circuit.node("out1");
    let output_two = circuit.node("out2");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd_node, ground, 1.8);
    circuit.voltage_source("VIN1", input_one, ground, 0.9);
    circuit.voltage_source("VIN2", input_two, ground, 0.9);
    // The tail sink pulls 100 uA out of the pair's source node.
    circuit.current_source("ITAIL", ground, tail, 100e-6);
    circuit.resistor("RD1", vdd_node, output_one, 10_000.0);
    circuit.resistor("RD2", vdd_node, output_two, 10_000.0);
    let model = MosfetModel::nmos(0.4, 1e-3);
    circuit.mosfet("M1", output_one, input_one, tail, ground, 1.0, 1.0, model);
    circuit.mosfet("M2", output_two, input_two, tail, ground, 1.0, 1.0, model);

    let point = circuit.operating_point().unwrap();
    let (v1, v2) = (
        point.voltage("out1").unwrap(),
        point.voltage("out2").unwrap(),
    );
    // Equal inputs and matched loads give equal outputs by symmetry.
    assert!((v1 - v2).abs() < 1e-9, "symmetric outputs {v1} and {v2}");

    // At the operating point the tail splits evenly, so Id = (VDD - Vout)/RD and
    // gm = sqrt(2 beta Id) in saturation; the differential gain is -gm RD.
    let drain_current = (1.8 - v1) / 10_000.0;
    close(drain_current, 50e-6, 0.02, "tail splits evenly");
    let gm = (2.0 * 1e-3 * drain_current).sqrt();
    let expected_gain = -gm * 10_000.0;

    // Sweeping one input with the other fixed applies vid = vin1 - 0.9, so the
    // slope of (vout1 - vout2) is the differential gain.
    let sweep = circuit.dc_sweep("VIN1", 0.898, 0.902, 0.001).unwrap();
    let differential_output = |value: f64| {
        let (_, solution) = sweep
            .iter()
            .find(|(swept, _)| (*swept - value).abs() < 1e-9)
            .unwrap();
        solution.voltage("out1").unwrap() - solution.voltage("out2").unwrap()
    };
    let measured_gain = (differential_output(0.902) - differential_output(0.898)) / (0.902 - 0.898);
    assert!(measured_gain < 0.0, "inverting gain {measured_gain}");
    close(measured_gain, expected_gain, 0.02, "differential gain");
}

#[test]
fn rlc_filter_resonance_and_half_power_points_match_q_and_bandwidth() {
    let resistance = 10.0;
    let inductance = 1e-3;
    let capacitance = 1e-6;
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let middle = circuit.node("mid");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("V1", input, ground, 0.0, Complex::real(1.0));
    circuit.resistor("R1", input, middle, resistance);
    circuit.inductor("L1", middle, output, inductance);
    circuit.capacitor("C1", output, ground, capacitance);

    let resonance = 1.0 / (2.0 * PI * (inductance * capacitance).sqrt());
    let quality = (inductance / capacitance).sqrt() / resistance;

    // Two responses of the same series RLC driven by a unit AC source:
    // H_C = V(out) is the capacitor voltage and H_R = V(in) - V(mid) is the
    // series current times R (the band-pass response).
    let solution = |frequency: f64| circuit.ac(frequency).unwrap();
    let capacitor = |frequency: f64| solution(frequency).voltage("out").unwrap().magnitude();
    let resistor = |frequency: f64| {
        (solution(frequency).voltage("in").unwrap() - solution(frequency).voltage("mid").unwrap())
            .magnitude()
    };

    // |H_C(w0)| = 1/(w0 R C) = sqrt(L/C)/R = Q.
    close(
        capacitor(resonance),
        quality,
        1e-9,
        "resonant magnitude equals Q",
    );

    // The band-pass response peaks at 1; its half-power points are the classic
    //   w1,2 = w0 (sqrt(1 + 1/(4Q^2)) -/+ 1/(2Q)),
    // whose separation is w0/Q = R/L radians per second.
    let w0 = 2.0 * PI * resonance;
    let root = (1.0 + 1.0 / (4.0 * quality * quality)).sqrt();
    let (f_low, f_high) = (
        w0 * (root - 1.0 / (2.0 * quality)) / (2.0 * PI),
        w0 * (root + 1.0 / (2.0 * quality)) / (2.0 * PI),
    );
    let half_power = 1.0 / 2.0f64.sqrt();
    close(resistor(resonance), 1.0, 1e-9, "band-pass peak");
    close(resistor(f_low), half_power, 1e-9, "-3 dB low point");
    close(resistor(f_high), half_power, 1e-9, "-3 dB high point");
    close(
        f_high - f_low,
        resistance / (2.0 * PI * inductance),
        1e-9,
        "analytic bandwidth",
    );

    // The capacitor response matches |H_C| = 1/sqrt((1 - u^2)^2 + (u/Q)^2)
    // with u = f/f0 across the sweep.
    for index in 0..=40 {
        let frequency = resonance / 10.0 * 100.0f64.powf(index as f64 / 40.0);
        let ratio = frequency / resonance;
        let expected = 1.0 / ((1.0 - ratio * ratio).powi(2) + (ratio / quality).powi(2)).sqrt();
        close(capacitor(frequency), expected, 1e-9, "capacitor response");
    }

    // Recover the band-pass half-power points from the simulated response.
    let mut crossings = Vec::new();
    let mut previous: Option<(f64, f64)> = None;
    let points = 2000;
    for index in 0..=points {
        let fraction = index as f64 / points as f64;
        let frequency = resonance / 10.0 * 100.0f64.powf(fraction);
        let value = resistor(frequency);
        if let Some((previous_frequency, previous_value)) = previous
            && (previous_value - half_power) * (value - half_power) < 0.0
        {
            let fraction = (half_power - previous_value) / (value - previous_value);
            let log_frequency =
                previous_frequency.ln() + fraction * (frequency.ln() - previous_frequency.ln());
            crossings.push(log_frequency.exp());
        }
        previous = Some((frequency, value));
    }
    assert_eq!(
        crossings.len(),
        2,
        "two half-power crossings: {crossings:?}"
    );
    close(crossings[0], f_low, 1e-3, "recovered -3 dB low point");
    close(crossings[1], f_high, 1e-3, "recovered -3 dB high point");
}
