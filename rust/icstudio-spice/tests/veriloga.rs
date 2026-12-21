//! Acceptance tests for the bounded Verilog-A front end wired into the native
//! SPICE engine: analytic device checks, transient and sweep integration, and
//! determinism of the stamp.

use std::collections::BTreeMap;

use icstudio_spice::{Circuit, Complex, DiodeModel, VerilogAModule, parse_verilog_a};

const RESISTOR: &str = "\
module va_resistor(p, n);
  parameter real r = 1k;
  analog begin
    I(p,n) <+ V(p,n) / r;
  end
endmodule
";

const DIODE: &str = "\
module va_diode(a, c);
  parameter real is = 1e-14;
  parameter real vt = 0.025852;
  analog begin
    I(a,c) <+ is * (exp(V(a,c) / vt) - 1);
  end
endmodule
";

fn module(source: &str) -> VerilogAModule {
    parse_verilog_a(source).unwrap_or_else(|error| panic!("parse failed: {error}"))
}

fn close(actual: f64, expected: f64, relative: f64, label: &str) {
    let tolerance = relative * expected.abs().max(1e-12);
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: expected {expected}, got {actual}"
    );
}

#[test]
fn verilog_a_resistor_matches_the_analytic_divider() {
    let module = module(RESISTOR);
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 10.0);
    circuit
        .verilog_a("RVA", &module, &[(0, input), (1, output)], &BTreeMap::new())
        .unwrap();
    circuit.resistor("R2", output, ground, 1000.0);

    let point = circuit.operating_point().unwrap();
    close(
        point.voltage("out").unwrap(),
        5.0,
        1e-8,
        "VA divider output",
    );
    close(point.voltage("in").unwrap(), 10.0, 1e-8, "source");
}

#[test]
fn verilog_a_diode_matches_the_builtin_diode_operating_point() {
    let model = DiodeModel::default();
    let mut builtin = Circuit::new();
    let input = builtin.node("in");
    let output = builtin.node("out");
    let ground = builtin.ground();
    builtin.voltage_source("V1", input, ground, 5.0);
    builtin.resistor("R1", input, output, 1000.0);
    builtin.diode("D1", output, ground, model);
    let expected = builtin.operating_point().unwrap().voltage("out").unwrap();

    let module = module(DIODE);
    let mut native = Circuit::new();
    let input = native.node("in");
    let output = native.node("out");
    let ground = native.ground();
    native.voltage_source("V1", input, ground, 5.0);
    native.resistor("R1", input, output, 1000.0);
    native
        .verilog_a(
            "DVA",
            &module,
            &[(0, output), (1, ground)],
            &BTreeMap::new(),
        )
        .unwrap();
    let actual = native.operating_point().unwrap().voltage("out").unwrap();
    close(actual, expected, 0.01, "Verilog-A diode vs built-in diode");
    assert!(actual > 0.5 && actual < 0.8, "diode voltage {actual}");
}

#[test]
fn verilog_a_resistor_rc_transient_matches_the_analytic_exponential() {
    let module = module(RESISTOR);
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, 0.0, 0.0, 10.0, 20.0);
    circuit
        .verilog_a("RVA", &module, &[(0, input), (1, output)], &BTreeMap::new())
        .unwrap();
    circuit.capacitor("C1", output, ground, 1e-6);

    let tau = 1e-3;
    let step = tau / 100.0;
    let result = circuit.transient(step, 1.5 * tau).unwrap();
    let trace = result.trace("out").unwrap();
    // t = 1.01 ms, one step past tau: v = 1 - exp(-1.01).
    let expected = 1.0 - (-1.01f64).exp();
    close(trace[101], expected, 0.02, "Verilog-A RC step");
}

#[test]
fn verilog_a_resistor_dc_sweep_is_linear() {
    let module = module(RESISTOR);
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 0.0);
    circuit
        .verilog_a("RVA", &module, &[(0, input), (1, output)], &BTreeMap::new())
        .unwrap();
    circuit.resistor("R2", output, ground, 1000.0);

    let points = circuit.dc_sweep("V1", 0.0, 10.0, 1.0).unwrap();
    assert_eq!(points.len(), 11);
    for (value, solution) in points {
        close(
            solution.voltage("out").unwrap(),
            value / 2.0,
            1e-8,
            "VA divider sweep",
        );
    }
}

#[test]
fn verilog_a_resistor_rc_lowpass_matches_the_analytic_magnitude() {
    let module = module(RESISTOR);
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("V1", input, ground, 0.0, Complex::real(1.0));
    circuit
        .verilog_a("RVA", &module, &[(0, input), (1, output)], &BTreeMap::new())
        .unwrap();
    circuit.capacitor("C1", output, ground, 1e-6);

    let cutoff = 1.0 / (2.0 * std::f64::consts::PI * 1e-3);
    let solution = circuit.ac(cutoff).unwrap();
    close(
        solution.voltage("out").unwrap().magnitude(),
        1.0 / 2.0f64.sqrt(),
        1e-9,
        "Verilog-A RC low-pass at cutoff",
    );
}

#[test]
fn invalid_modules_and_connections_are_rejected() {
    let mut circuit = Circuit::new();
    let a = circuit.node("a");
    let b = circuit.node("b");

    let undeclared = module("module m(p, n); analog I(p, x) <+ 1; endmodule");
    let error = circuit
        .verilog_a("X1", &undeclared, &[(0, a), (1, b)], &BTreeMap::new())
        .unwrap_err();
    assert!(
        error.to_string().contains("undeclared terminal 'x'"),
        "{error}"
    );

    let no_contribution = module("module m(p, n); analog begin real x; x = 1; end endmodule");
    let error = circuit
        .verilog_a("X2", &no_contribution, &[(0, a), (1, b)], &BTreeMap::new())
        .unwrap_err();
    assert!(error.to_string().contains("no contribution"), "{error}");

    let resistor = module(RESISTOR);
    let error = circuit
        .verilog_a("X3", &resistor, &[(0, a)], &BTreeMap::new())
        .unwrap_err();
    assert!(
        error.to_string().contains("does not connect terminal 'n'"),
        "{error}"
    );

    let mut parameters = BTreeMap::new();
    parameters.insert("typo".to_string(), 1.0);
    let error = circuit
        .verilog_a("X4", &resistor, &[(0, a), (1, b)], &parameters)
        .unwrap_err();
    assert!(
        error.to_string().contains("unknown parameter 'typo'"),
        "{error}"
    );

    let error = circuit
        .verilog_a("X5", &resistor, &[(0, a), (1, 99)], &BTreeMap::new())
        .unwrap_err();
    assert!(
        error.to_string().contains("unknown circuit node index"),
        "{error}"
    );
}

const CAPACITOR: &str = "\
module va_capacitor(p, n);
  parameter real c = 1n;
  analog begin
    I(p,n) <+ ddt(c * V(p,n));
  end
endmodule
";

const INTEGRATOR: &str = "\
module va_integrator(p, n);
  analog begin
    I(p,n) <+ idt(V(p,n));
  end
endmodule
";

/// 1 V step through 1 k into 1 nF (`tau = 1 us`), with either a native
/// capacitor or the behavioural `ddt` capacitor.
fn rc_circuit(behavioural: bool) -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_pulse("V1", input, ground, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0);
    circuit.resistor("R1", input, output, 1e3);
    if behavioural {
        let module = module(CAPACITOR);
        circuit
            .verilog_a(
                "CVA",
                &module,
                &[(0, output), (1, ground)],
                &BTreeMap::new(),
            )
            .unwrap();
    } else {
        circuit.capacitor("C1", output, ground, 1e-9);
    }
    circuit
}

#[test]
fn verilog_a_capacitor_matches_a_native_capacitor_in_transient() {
    let step = 1e-8;
    let native = rc_circuit(false).transient(step, 1e-6).unwrap();
    let behavioural = rc_circuit(true).transient(step, 1e-6).unwrap();
    let native = native.trace("out").unwrap();
    let behavioural = behavioural.trace("out").unwrap();
    assert_eq!(native.len(), behavioural.len());
    let mut worst: f64 = 0.0;
    for (a, b) in native.iter().zip(behavioural) {
        worst = worst.max((a - b).abs() / a.abs().max(b.abs()).max(1e-12));
    }
    assert!(worst < 1e-6, "worst relative difference {worst}");
    // And it is the backward-Euler RC step, v_k = 1 - (1/(1 + h/tau))^k.
    let ratio = 1.0 / (1.0 + step / 1e-6);
    for (index, value) in behavioural.iter().enumerate() {
        let expected = 1.0 - ratio.powi(index as i32);
        assert!(
            (value - expected).abs() <= expected.abs().max(1e-12) * 1e-6,
            "step {index}: {value} vs {expected}"
        );
    }
}

#[test]
fn verilog_a_integrator_matches_an_analytic_ramp() {
    let module = module(INTEGRATOR);
    let step = 1e-6;
    let stop = 10.0 * step;
    let resistance = 1000.0;
    // V1 drives `in`; the integrator spans in -> out and `out` leaks to
    // ground through R. With I = integral(V_in - V_out dt) and V_out = R I the
    // node follows dV/dt = R (V_in - V), whose backward-Euler solution is
    // V_n = 1 - (1 / (1 + h R))^n: a ramp V ~ R t early on.
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 1.0);
    circuit
        .verilog_a("IVA", &module, &[(0, input), (1, output)], &BTreeMap::new())
        .unwrap();
    circuit.resistor("R1", output, ground, resistance);

    let result = circuit.transient(step, stop).unwrap();
    let trace = result.trace("out").unwrap();
    assert_eq!(trace.len(), 11);
    let ratio = 1.0 / (1.0 + step * resistance);
    for (index, value) in trace.iter().enumerate() {
        let expected = 1.0 - ratio.powi(index as i32);
        assert!(
            (value - expected).abs() <= expected.abs().max(1e-12) * 1e-6,
            "step {index}: {value} vs analytic {expected}"
        );
    }
    // Early on this is the ramp V = R t (within the 0.5% leak at n = 10).
    let tenth = trace[10];
    let ramp = resistance * 10.0 * step;
    assert!(
        (tenth - ramp).abs() / ramp < 0.01,
        "early ramp {tenth} vs {ramp}"
    );
}

#[test]
fn the_stamp_is_deterministic() {
    let module = module(DIODE);
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 1.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit
        .verilog_a(
            "DVA",
            &module,
            &[(0, output), (1, ground)],
            &BTreeMap::new(),
        )
        .unwrap();

    let first = circuit.operating_point().unwrap();
    let second = circuit.operating_point().unwrap();
    assert_eq!(first, second, "the operating-point stamp is deterministic");

    let mut voltages = BTreeMap::new();
    voltages.insert("a".to_string(), 0.55);
    voltages.insert("c".to_string(), 0.0);
    let parameters = BTreeMap::new();
    let first = module
        .evaluate_with_jacobian(&voltages, &parameters)
        .unwrap();
    let second = module
        .evaluate_with_jacobian(&voltages, &parameters)
        .unwrap();
    assert_eq!(first, second, "the evaluator is bit-for-bit deterministic");
}
