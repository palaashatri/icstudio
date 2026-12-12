//! Analytic acceptance tests for the native SPICE engine: a resistive divider,
//! an RC step response, an RL step, a series-RLC AC resonance, a diode clamp,
//! a MOSFET inverter, and a current mirror.

use icstudio_spice::{Circuit, Complex, DiodeModel, MosfetModel};

fn close(actual: f64, expected: f64, relative: f64, label: &str) {
    let tolerance = relative * expected.abs().max(1e-12);
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: expected {expected}, got {actual}"
    );
}

#[test]
fn resistive_divider_is_exact() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 10.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.resistor("R2", output, ground, 1000.0);

    let point = circuit.operating_point().unwrap();
    close(point.voltage("out").unwrap(), 5.0, 1e-8, "divider");
    close(point.voltage("in").unwrap(), 10.0, 1e-8, "source");
}

#[test]
fn capacitor_is_open_at_operating_point() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 10.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);

    let point = circuit.operating_point().unwrap();
    close(point.voltage("out").unwrap(), 10.0, 1e-8, "open capacitor");
}

#[test]
fn rc_step_matches_the_analytic_exponential() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, 0.0, 0.0, 10.0, 20.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);

    let tau = 1e-3;
    let step = tau / 100.0;
    let result = circuit.transient(step, 1.5 * tau).unwrap();
    let trace = result.trace("out").unwrap();
    let at_tau = trace[101]; // t = 1.01 ms, one step past tau
    let expected = 1.0 - (-1.01f64).exp();
    close(at_tau, expected, 0.02, "RC step");
}

#[test]
fn rl_step_matches_the_analytic_exponential() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let middle = circuit.node("mid");
    let ground = circuit.ground();
    circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, 0.0, 0.0, 10.0, 20.0);
    circuit.resistor("R1", input, middle, 1000.0);
    circuit.inductor("L1", middle, ground, 1e-3);

    let tau = 1e-6;
    let step = tau / 100.0;
    let result = circuit.transient(step, 1.5 * tau).unwrap();
    let trace = result.trace("mid").unwrap();
    // v(mid) = V e^{-t/tau} for the series RL step.
    let expected = (-1.01f64).exp();
    close(trace[101], expected, 0.02, "RL step");
}

#[test]
fn series_rlc_resonance_matches_the_analytic_quality_factor() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let middle = circuit.node("mid");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("V1", input, ground, 0.0, Complex::real(1.0));
    circuit.resistor("R1", input, middle, 10.0);
    circuit.inductor("L1", middle, output, 1e-3);
    circuit.capacitor("C1", output, ground, 1e-6);

    let resonance = 1.0 / (2.0 * std::f64::consts::PI * (1e-3f64 * 1e-6).sqrt());
    let quality = (1e-3f64 / 1e-6).sqrt() / 10.0;
    let solution = circuit.ac(resonance).unwrap();
    close(
        solution.voltage("out").unwrap().magnitude(),
        quality,
        0.01,
        "RLC Q",
    );
}

#[test]
fn diode_clamp_satisfies_kcl_at_the_junction() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    let model = DiodeModel::default();
    circuit.voltage_source("V1", input, ground, 5.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.diode("D1", output, ground, model);

    let point = circuit.operating_point().unwrap();
    let voltage = point.voltage("out").unwrap();
    let vt = model.emission * model.thermal_voltage;
    let diode = model.saturation_current * ((voltage / vt).exp() - 1.0);
    let resistor = (5.0 - voltage) / 1000.0;
    close(diode, resistor, 0.01, "diode KCL");
    assert!(voltage > 0.5 && voltage < 0.8, "diode voltage {voltage}");
}

#[test]
fn mosfet_inverter_switches() {
    let mut circuit = Circuit::new();
    let vdd_node = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd_node, ground, 1.8);
    circuit.voltage_source("VIN", input, ground, 0.0);
    circuit.resistor("RD", vdd_node, output, 10_000.0);
    circuit.mosfet(
        "M1",
        output,
        input,
        ground,
        ground,
        1.0,
        1.0,
        MosfetModel::nmos(0.4, 1e-3),
    );

    let low = circuit.operating_point().unwrap();
    close(low.voltage("out").unwrap(), 1.8, 1e-8, "off inverter");

    let mut high_input = circuit.clone();
    for element in high_input.elements_mut() {
        if let icstudio_spice::Element::VoltageSource { name, dc, .. } = element
            && name == "VIN"
        {
            *dc = 1.8;
        }
    }
    let high = high_input.operating_point().unwrap();
    assert!(
        high.voltage("out").unwrap() < 0.2,
        "on inverter output {}",
        high.voltage("out").unwrap()
    );
}

#[test]
fn transient_waveforms_are_stored_with_provenance() {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, 0.0, 0.0, 10.0, 20.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);

    let manifest = icstudio_results::RunManifest {
        run_id: "run-rc".to_string(),
        project_id: "0123456789abcdef0123456789abcdef".to_string(),
        project_revision: 3,
        analysis: "transient".to_string(),
        input_hash: "rc-step".to_string(),
        solver: "icstudio-reference".to_string(),
        solver_version: "0.1.0".to_string(),
    };
    let results = circuit.transient_results(manifest, 1e-5, 1e-4).unwrap();
    let text = icstudio_results::ResultCodec::serialize(&results).unwrap();
    let decoded = icstudio_results::ResultCodec::deserialize(&text).unwrap();
    assert_eq!(
        results.summary_json().unwrap(),
        decoded.summary_json().unwrap()
    );
    assert!(text.starts_with(
        "ICSTUDIO_RESULTS\t1\nrun\trun-rc\t0123456789abcdef0123456789abcdef\t3\ttransient\trc-step\ticstudio-reference\t0.1.0\n"
    ));
    assert_eq!(2, decoded.signals().len());
}

#[test]
fn ac_results_store_magnitudes_over_a_logarithmic_sweep() {
    // RC low-pass driven by a unit AC source: |H| = 1 / sqrt(1 + (f/fc)^2).
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("V1", input, ground, 0.0, Complex::real(1.0));
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);

    let cutoff = 1.0 / (2.0 * std::f64::consts::PI * 1e-3);
    let manifest = icstudio_results::RunManifest {
        run_id: "run-ac".to_string(),
        project_id: "0123456789abcdef0123456789abcdef".to_string(),
        project_revision: 3,
        analysis: "ac".to_string(),
        input_hash: "rc-lowpass".to_string(),
        solver: "icstudio-reference".to_string(),
        solver_version: "0.1.0".to_string(),
    };
    let results = circuit
        .ac_results(manifest, cutoff / 10.0, cutoff * 10.0, 3)
        .unwrap();

    // Three points over two decades are spaced logarithmically.
    let signal = &results.signals()["out|mag|"];
    assert_eq!(signal.unit, "V");
    assert_eq!(signal.axis[0], cutoff / 10.0);
    assert_eq!(signal.axis[2], cutoff * 10.0);
    close(signal.axis[1], cutoff, 1e-12, "log spacing");

    let expected = |frequency: f64| 1.0 / (1.0 + (frequency / cutoff).powi(2)).sqrt();
    for (index, frequency) in signal.axis.iter().enumerate() {
        close(
            signal.values[index],
            expected(*frequency),
            1e-6,
            "RC magnitude",
        );
    }
    // Ground is not a stored signal, and every signal shares the axis.
    assert!(!results.signals().contains_key("0|mag|"));
    for stored in results.signals().values() {
        assert_eq!(stored.axis, signal.axis);
    }

    // Malformed sweeps are rejected instead of producing a non-monotonic axis.
    let manifest = results.manifest().clone();
    assert!(circuit.ac_results(manifest.clone(), 1.0, 10.0, 0).is_err());
    assert!(circuit.ac_results(manifest.clone(), 0.0, 10.0, 2).is_err());
    assert!(circuit.ac_results(manifest, 10.0, 1.0, 2).is_err());
}

#[test]
fn current_mirror_copies_the_reference_current() {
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
    let reference = (1.8 - point.voltage("gate").unwrap()) / 10_000.0;
    let copied = (1.8 - point.voltage("out").unwrap()) / 10_000.0;
    close(copied, reference, 0.02, "current mirror");
}
