//! Analytic acceptance tests for noise analysis: Johnson-Nyquist resistor
//! noise, RC shaping and `kT/C` integration, MOSFET thermal noise versus
//! `gm`, the 1/f slope of flicker noise, and input referral.

use icstudio_spice::{Circuit, Complex, MosfetModel, NoiseParameters};

/// Nominal temperature of the reference engine (K).
const TEMPERATURE: f64 = 300.15;
/// Boltzmann constant (J/K).
const BOLTZMANN: f64 = 1.380_649e-23;

fn relative(actual: f64, expected: f64) -> f64 {
    (actual - expected).abs() / expected.abs().max(1e-30)
}

/// A resistor-loaded common-source stage: `VDD` at `vdd`, `VIN` at the gate,
/// `RD` from `vdd` to `out`, and a Level-1 NMOS driver with no channel-length
/// modulation (so the drain output impedance is exactly `RD`).
fn common_source(gate_bias: f64, supply: f64, load: f64) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, supply);
    circuit.voltage_source_ac("VIN", input, ground, gate_bias, Complex::real(1.0));
    circuit.resistor("RD", vdd, output, load);
    let driver = MosfetModel {
        lambda: 0.0,
        gamma: 0.0,
        ..MosfetModel::nmos(0.4, 1.0e-3)
    };
    circuit.mosfet("M1", output, input, ground, ground, 10.0, 1.0, driver);
    circuit
}

#[test]
fn resistor_noise_matches_johnson_nyquist() {
    // A source resistance R1 loaded by R2: the noise at `out` is the thermal
    // noise of the parallel combination, 4kT(R1||R2).
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("VIN", input, ground, 0.0, Complex::real(1.0));
    circuit.resistor("R1", input, output, 1000.0);
    circuit.resistor("R2", output, ground, 1000.0);

    let result = circuit.noise("out", "VIN", 1.0, 1.0e6, 7).unwrap();
    let expected = 4.0 * BOLTZMANN * TEMPERATURE * 500.0;
    assert_eq!(result.frequencies.len(), 7);
    assert_eq!(result.output_density.len(), 7);
    for density in &result.output_density {
        assert!(
            relative(*density, expected) < 1e-3,
            "Johnson noise: expected {expected}, got {density}"
        );
    }
    // White noise is flat: every point carries the same density.
    let first = result.output_density[0];
    assert!(result.output_density.iter().all(|d| *d == first));
}

#[test]
fn rc_low_pass_shapes_the_spectrum_and_integrates_to_k_t_over_c() {
    let resistance = 1000.0;
    let capacitance = 1.0e-9;
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("VIN", input, ground, 0.0, Complex::real(1.0));
    circuit.resistor("R1", input, output, resistance);
    circuit.capacitor("C1", output, ground, capacitance);

    let result = circuit.noise("out", "VIN", 1.0, 1.0e9, 2000).unwrap();
    let tau = resistance * capacitance;
    for (frequency, density) in result.frequencies.iter().zip(&result.output_density) {
        let omega = 2.0 * std::f64::consts::PI * frequency;
        let expected =
            4.0 * BOLTZMANN * TEMPERATURE * resistance / (1.0 + (omega * tau) * (omega * tau));
        assert!(
            relative(*density, expected) < 1e-6,
            "RC shaping at {frequency} Hz: expected {expected}, got {density}"
        );
    }
    let expected_variance = BOLTZMANN * TEMPERATURE / capacitance;
    assert!(
        relative(result.integrated_output_variance, expected_variance) < 0.02,
        "kT/C: expected {expected_variance}, got {}",
        result.integrated_output_variance
    );
}

#[test]
fn mosfet_thermal_noise_scales_with_gm() {
    let load = 1.0e5;
    let supply = 100.0;
    let thermal = |gate_bias: f64| {
        let result = common_source(gate_bias, supply, load)
            .noise("out", "VIN", 1.0e3, 1.0e3, 1)
            .unwrap();
        // The load resistor alone contributes 4kT RD; the rest is the MOSFET.
        result.output_density[0] - 4.0 * BOLTZMANN * TEMPERATURE * load
    };
    let low = thermal(0.5); // overdrive 0.1 V
    let high = thermal(0.6); // overdrive 0.2 V, twice the gm
    assert!(low > 0.0 && high > 0.0);
    assert!(
        relative(high, 2.0 * low) < 1e-6,
        "thermal noise must scale with gm: {low} -> {high}"
    );
}

#[test]
fn flicker_noise_falls_as_one_over_f() {
    let circuit = common_source(0.6, 100.0, 1.0e5);
    let parameters = NoiseParameters {
        flicker_kf: 1.0e-6,
        flicker_af: 1.0,
        ..NoiseParameters::default()
    };
    let result = circuit
        .noise_with_parameters("out", "VIN", 1.0, 10.0, 11, &parameters)
        .unwrap();
    let first = result.output_density.first().copied().unwrap();
    let last = result.output_density.last().copied().unwrap();
    let slope = (last / first).ln() / 10.0_f64.ln();
    assert!(
        (slope + 1.0).abs() < 0.01,
        "flicker slope over one decade: expected -1, got {slope}"
    );
}

#[test]
fn input_referred_noise_is_output_over_gain_squared() {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 2.0);
    circuit.voltage_source_ac("VIN", input, ground, 0.7, Complex::real(1.0));
    circuit.resistor("RD", vdd, output, 20_000.0);
    circuit.capacitor("CL", output, ground, 1.0e-12);
    let driver = MosfetModel {
        lambda: 0.02,
        gamma: 0.0,
        ..MosfetModel::nmos(0.4, 1.0e-3)
    };
    circuit.mosfet("M1", output, input, ground, ground, 10.0, 1.0, driver);

    let result = circuit.noise("out", "VIN", 10.0, 1.0e8, 25).unwrap();
    for ((frequency, output), referred) in result
        .frequencies
        .iter()
        .zip(&result.output_density)
        .zip(&result.input_referred)
    {
        let gain = circuit
            .ac(*frequency)
            .unwrap()
            .voltage("out")
            .unwrap()
            .abs_squared();
        assert!(gain > 0.0);
        assert!(
            relative(*referred, output / gain) < 1e-9,
            "input referral at {frequency} Hz: {} vs {}",
            referred,
            output / gain
        );
    }
}
