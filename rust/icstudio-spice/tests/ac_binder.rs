//! Binder AC sources: the `ac`/`acphase` instance parameters on voltage and
//! current sources become the elements' AC phasors (standard SPICE AC-source
//! specification), so every product path that binds through a netlist can
//! excite an AC analysis. Before this binding, bound sources always carried
//! a zero phasor and every bound AC response was identically zero.

use std::collections::BTreeMap;

use icstudio_netlist::SpiceParser;
use icstudio_spice::{Circuit, from_netlist};

/// Capacitor for a 1 kHz cutoff with a 1 kohm resistor: 1 / (2 * pi * R * fc).
const C_FOR_1KHZ_FC: &str = "159.15494309189535n";
const C_FOR_1KHZ_FC_VALUE: f64 = 159.15494309189535e-9;
const R_VALUE: f64 = 1000.0;

fn cutoff_hz(resistance: f64, capacitance: f64) -> f64 {
    1.0 / (2.0 * std::f64::consts::PI * resistance * capacitance)
}

fn bind(body: &str) -> Circuit {
    let text = format!("ac binder\n.subckt top in out 0\n{body}\n.ends top\n");
    let netlist = SpiceParser::parse(&text).unwrap();
    from_netlist(&netlist, &BTreeMap::new(), &BTreeMap::new()).unwrap()
}

fn bind_error(body: &str) -> String {
    let text = format!("ac binder\n.subckt top in out 0\n{body}\n.ends top\n");
    let netlist = SpiceParser::parse(&text).unwrap();
    from_netlist(&netlist, &BTreeMap::new(), &BTreeMap::new())
        .unwrap_err()
        .to_string()
}

fn close(actual: f64, expected: f64, rel: f64, label: &str) {
    assert!(
        (actual - expected).abs() <= rel * expected.abs(),
        "{label}: expected {expected}, got {actual}"
    );
}

#[test]
fn voltage_ac_parameter_matches_rc_lowpass_at_cutoff() {
    let circuit = bind(&format!(
        "V1 in 0 0 ac=1\nR1 in out 1k\nC1 out 0 {C_FOR_1KHZ_FC}"
    ));
    let fc = cutoff_hz(R_VALUE, C_FOR_1KHZ_FC_VALUE);
    let frequency = 1000.0;
    let solution = circuit.ac(frequency).unwrap();
    let out = solution.voltage("out").unwrap();
    let expected_magnitude = 1.0 / (1.0 + (frequency / fc).powi(2)).sqrt();
    close(out.magnitude(), expected_magnitude, 1e-6, "RC |H(fc)|");
    assert!(
        (out.phase() - (-(frequency / fc).atan())).abs() <= 1e-6,
        "RC phase at fc: expected {}, got {}",
        -(frequency / fc).atan(),
        out.phase()
    );
    // The DC value stays 0 in the operating point: `ac` is AC-only.
    let dc_out = circuit.operating_point().unwrap().voltage("out").unwrap();
    assert!(
        dc_out.abs() <= 1e-12,
        "RC DC operating point: expected ~0, got {dc_out}"
    );
}

#[test]
fn current_ac_parameter_matches_parallel_rc_at_cutoff() {
    let circuit = bind(&format!(
        "I1 out 0 0 ac=1m\nR1 out 0 1k\nC1 out 0 {C_FOR_1KHZ_FC}"
    ));
    let fc = cutoff_hz(R_VALUE, C_FOR_1KHZ_FC_VALUE);
    let frequency = 1000.0;
    let out = circuit.ac(frequency).unwrap().voltage("out").unwrap();
    // |Z| of R||C at fc is R / sqrt(2); the 1 mA phasor drives it.
    let expected = 1e-3 * R_VALUE / (1.0 + (frequency / fc).powi(2)).sqrt();
    close(out.magnitude(), expected, 1e-6, "parallel RC |Vout|");
    assert!(
        (out.phase() + std::f64::consts::FRAC_PI_4).abs() <= 1e-6,
        "parallel RC phase at fc: expected -pi/4, got {}",
        out.phase()
    );
}

#[test]
fn acphase_is_in_degrees_and_shifts_the_response_by_quadrature() {
    // A purely resistive divider passes the source phasor through scaled by
    // one half, so `ac=1 acphase=90` must land on the imaginary axis. The
    // uppercase parameter names use the binder's case-insensitive lookup.
    let resistive = bind("V1 in 0 0 AC=1 ACPHASE=90\nR1 in out 1k\nR2 out 0 1k");
    let out = resistive.ac(1000.0).unwrap().voltage("out").unwrap();
    assert!(
        out.re.abs() <= 1e-12,
        "quadrature divider real part: expected ~0, got {}",
        out.re
    );
    close(out.im, 0.5, 1e-9, "quadrature divider imaginary part");

    // On the RC low-pass at cutoff the -45 degree network phase adds to the
    // source phase: in-phase gives -45 degrees, acphase=90 gives +45, a
    // difference of exactly a quarter turn, at unchanged magnitude.
    let deck = |source: &str| bind(&format!("{source}\nR1 in out 1k\nC1 out 0 {C_FOR_1KHZ_FC}"));
    let in_phase = deck("V1 in 0 0 ac=1")
        .ac(1000.0)
        .unwrap()
        .voltage("out")
        .unwrap();
    let quadrature = deck("V1 in 0 0 ac=1 acphase=90")
        .ac(1000.0)
        .unwrap()
        .voltage("out")
        .unwrap();
    close(
        quadrature.magnitude(),
        in_phase.magnitude(),
        1e-9,
        "quadrature magnitude equals in-phase magnitude",
    );
    let shift = quadrature.phase() - in_phase.phase();
    assert!(
        (shift - std::f64::consts::FRAC_PI_2).abs() <= 1e-6,
        "phase shift: expected +pi/2, got {shift}"
    );
}

#[test]
fn waveform_and_ac_coexist_on_one_bound_voltage_source() {
    // PWL ramps 0 -> 1 over the 1 ms RC time constant, then holds; `ac=2`
    // rides along for AC. Transient must follow the waveform and AC must
    // follow the phasor, on the same bound circuit.
    let circuit = bind("V1 in 0 0 waveform=pwl:0,0,1m,1,2m,1 ac=2\nR1 in out 1k\nC1 out 0 1u");

    let transient = circuit.transient(50e-6, 2e-3).unwrap();
    let near_1ms = transient
        .times
        .iter()
        .enumerate()
        .min_by(|(_, a), (_, b)| (**a - 1e-3).abs().partial_cmp(&(**b - 1e-3).abs()).unwrap())
        .map(|(index, _)| index)
        .unwrap();
    let input = transient.trace("in").unwrap();
    assert!(
        (input[near_1ms] - 1.0).abs() <= 1e-6,
        "PWL input at 1 ms: expected 1, got {}",
        input[near_1ms]
    );
    assert_eq!(input[0], 0.0, "PWL input at t=0");
    // Ramp response of RC at t = 2*tau with the input then held at 1 for a
    // further tau: 1 - (1 - e^-1) * e^-1.
    let expected_final = 1.0 - (1.0 - (-1.0f64).exp()) * (-1.0f64).exp();
    let output = transient.trace("out").unwrap();
    assert!(
        (output[output.len() - 1] - expected_final).abs() <= 0.02,
        "RC ramp output at 2 ms: expected {expected_final}, got {}",
        output[output.len() - 1]
    );

    // Same circuit, AC: |H| = 2 / sqrt(1 + (f/fc)^2) with fc from R=1k, C=1u.
    let fc = cutoff_hz(R_VALUE, 1e-6);
    let frequency = 10_000.0;
    let out = circuit.ac(frequency).unwrap().voltage("out").unwrap();
    let expected_magnitude = 2.0 / (1.0 + (frequency / fc).powi(2)).sqrt();
    close(
        out.magnitude(),
        expected_magnitude,
        1e-6,
        "waveform source AC |H|",
    );
}

#[test]
fn waveform_and_ac_coexist_on_one_bound_current_source() {
    let circuit = bind("I1 out 0 0 waveform=pwl:0,0,1m,1m,2m,1m ac=1m\nR1 out 0 1k");

    let out = circuit.ac(1000.0).unwrap().voltage("out").unwrap();
    close(
        out.magnitude(),
        1.0,
        1e-9,
        "current waveform source AC magnitude",
    );

    let transient = circuit.transient(50e-6, 2e-3).unwrap();
    let trace = transient.trace("out").unwrap();
    assert!(
        (trace[trace.len() - 1] - 1.0).abs() <= 1e-6,
        "held 1 mA into 1k at 2 ms: expected 1 V, got {}",
        trace[trace.len() - 1]
    );
    assert_eq!(trace[0], 0.0, "current waveform at t=0");
}

#[test]
fn invalid_ac_and_acphase_parameters_are_named() {
    // (source line, filler, instance, parameter, raw value)
    let cases = [
        ("V1 in 0 0 ac=nope", "R1 in out 1k", "V1", "ac", "nope"),
        (
            "V1 in 0 0 ac=1 acphase=nope",
            "R1 in out 1k",
            "V1",
            "acphase",
            "nope",
        ),
        ("V1 in 0 0 ac=inf", "R1 in out 1k", "V1", "ac", "inf"),
        (
            "V1 in 0 0 ac=1 acphase=1e999",
            "R1 in out 1k",
            "V1",
            "acphase",
            "1e999",
        ),
        ("I1 out 0 0 ac=abc", "R1 out 0 1k", "I1", "ac", "abc"),
    ];
    for (source, filler, instance, parameter, raw) in cases {
        let error = bind_error(&format!("{source}\n{filler}"));
        assert!(
            error.contains(&format!("instance '{instance}'"))
                && error.contains(&format!("'{parameter}'"))
                && error.contains(raw),
            "{parameter}={raw} on {instance}: error must name instance, parameter and raw value, got: {error}"
        );
    }

    // Phase without a magnitude is a named error on both source kinds:
    // silently dropping it would hide a dead (zero) AC excitation.
    for source in ["V1 in 0 0 acphase=90", "I1 out 0 0 acphase=-45"] {
        let filler = if source.starts_with('V') {
            "R1 in out 1k"
        } else {
            "R1 out 0 1k"
        };
        let instance = &source[..2];
        let error = bind_error(&format!("{source}\n{filler}"));
        assert!(
            error.contains(&format!("instance '{instance}'"))
                && error.contains("'acphase'")
                && error.contains("requires an 'ac' magnitude"),
            "orphan acphase on {instance}: got: {error}"
        );
    }
}

#[test]
fn absent_or_zero_ac_keeps_the_legacy_zero_phasor_and_dc() {
    for source in ["V1 in 0 1", "V1 in 0 1 ac=0"] {
        let circuit = bind(&format!("{source}\nR1 in out 1k\nR2 out 0 1k"));
        close(
            circuit.operating_point().unwrap().voltage("out").unwrap(),
            0.5,
            1e-9,
            "DC divider operating point",
        );
        let out = circuit.ac(1000.0).unwrap().voltage("out").unwrap();
        assert_eq!(out, icstudio_spice::Complex::ZERO, "legacy AC response");
    }
}

#[test]
fn ac_magnitude_takes_spice_suffix_scaling_and_may_be_negative() {
    let suffixed = bind("V1 in 0 0 ac=1m\nR1 in out 1k\nR2 out 0 1k");
    let out = suffixed.ac(1000.0).unwrap().voltage("out").unwrap();
    close(out.magnitude(), 5e-4, 1e-9, "ac=1m divider magnitude");

    // A negative magnitude is the standard SPICE 180-degree flip.
    let negative = bind("V1 in 0 0 ac=-2\nR1 in out 1k\nR2 out 0 1k");
    let out = negative.ac(1000.0).unwrap().voltage("out").unwrap();
    close(out.re, -1.0, 1e-9, "negative ac divider real part");
    assert!(
        out.im.abs() <= 1e-12,
        "negative ac divider imaginary part: expected ~0, got {}",
        out.im
    );
}
