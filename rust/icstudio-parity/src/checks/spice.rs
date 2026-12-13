//! SPICE parity checks: resistive divider, RC step, RLC resonance, diode
//! junction KCL, MOSFET inverter switching, and a current mirror.
//!
//! Every measurement comes from `icstudio-spice` through `Circuit`; the
//! expected values are the closed-form circuit results.

use crate::Check;
use crate::checks::guard;
use crate::fixtures::{RC_TAU, rc_step_circuit, rlc_circuit, rlc_quality, rlc_resonance};
use icstudio_spice::{Circuit, DiodeModel, Element, MosfetModel};

/// 10 V across two equal 1 kohm resistors: v(out) = 5 V.
pub fn divider() -> Check {
    const ENGINE: &str = "spice";
    const NAME: &str = "divider";
    guard(ENGINE, NAME, || {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("V1", input, ground, 10.0);
        circuit.resistor("R1", input, output, 1000.0);
        circuit.resistor("R2", output, ground, 1000.0);
        let point = circuit
            .operating_point()
            .map_err(|error| error.to_string())?;
        let measured = point.voltage("out").map_err(|error| error.to_string())?;
        Ok(Check::relative(
            ENGINE,
            NAME,
            5.0,
            measured,
            1e-8,
            "operating point of a 1:1 divider driven by 10 V",
        ))
    })
}

/// Backward-Euler RC step one step past one time constant, against
/// `1 - exp(-1.01)` (the analytic value at t = 1.01 tau).
pub fn rc_step() -> Check {
    const ENGINE: &str = "spice";
    const NAME: &str = "rc_step";
    guard(ENGINE, NAME, || {
        let circuit = rc_step_circuit();
        let step = RC_TAU / 100.0;
        let result = circuit
            .transient(step, 1.5 * RC_TAU)
            .map_err(|error| error.to_string())?;
        let trace = result.trace("out").map_err(|error| error.to_string())?;
        let measured = trace[101];
        let expected = 1.0 - (-1.01f64).exp();
        Ok(Check::relative(
            ENGINE,
            NAME,
            expected,
            measured,
            0.02,
            "transient v(out) at t = 1.01 tau against the analytic exponential",
        ))
    })
}

/// Series-RLC peak at resonance against the analytic quality factor
/// `Q = sqrt(L/C)/R`.
pub fn rlc_resonance_q() -> Check {
    const ENGINE: &str = "spice";
    const NAME: &str = "rlc_resonance_q";
    guard(ENGINE, NAME, || {
        let circuit = rlc_circuit();
        let solution = circuit
            .ac(rlc_resonance())
            .map_err(|error| error.to_string())?;
        let measured = solution
            .voltage("out")
            .map_err(|error| error.to_string())?
            .magnitude();
        Ok(Check::relative(
            ENGINE,
            NAME,
            rlc_quality(),
            measured,
            0.01,
            "AC |v(out)| at the resonance frequency",
        ))
    })
}

/// Diode/resistor junction KCL: the current the engine's diode conducts must
/// equal the current the resistor delivers.
pub fn diode_kcl() -> Check {
    const ENGINE: &str = "spice";
    const NAME: &str = "diode_kcl";
    guard(ENGINE, NAME, || {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        let model = DiodeModel::default();
        circuit.voltage_source("V1", input, ground, 5.0);
        circuit.resistor("R1", input, output, 1000.0);
        circuit.diode("D1", output, ground, model);
        let point = circuit
            .operating_point()
            .map_err(|error| error.to_string())?;
        let voltage = point.voltage("out").map_err(|error| error.to_string())?;
        let thermal = model.emission * model.thermal_voltage;
        let diode_current = model.saturation_current * ((voltage / thermal).exp() - 1.0);
        let resistor_current = (5.0 - voltage) / 1000.0;
        Ok(Check::relative(
            ENGINE,
            NAME,
            resistor_current,
            diode_current,
            0.01,
            "Shockley diode current against the resistor current at the junction",
        ))
    })
}

/// MOSFET inverter: a 1.8 V input must pull the 10 kohm load output below
/// 0.2 V (the off state reads 1.8 V and is noted in the detail).
pub fn inverter_switching() -> Check {
    const ENGINE: &str = "spice";
    const NAME: &str = "inverter_switching";
    guard(ENGINE, NAME, || {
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
        let off = circuit
            .operating_point()
            .map_err(|error| error.to_string())?;
        let off_output = off.voltage("out").map_err(|error| error.to_string())?;
        let mut driven = circuit.clone();
        for element in driven.elements_mut() {
            if let Element::VoltageSource { name, dc, .. } = element
                && name == "VIN"
            {
                *dc = 1.8;
            }
        }
        let on = driven
            .operating_point()
            .map_err(|error| error.to_string())?;
        let on_output = on.voltage("out").map_err(|error| error.to_string())?;
        Ok(Check::custom(
            ENGINE,
            NAME,
            0.0,
            on_output,
            0.2,
            on_output < 0.2 && (off_output - 1.8).abs() < 1e-6,
            "inverter on-state output (off-state output is 1.8 V); criterion on-state < 0.2 V",
        ))
    })
}

/// Current mirror: the copied load current matches the reference current.
pub fn current_mirror() -> Check {
    const ENGINE: &str = "spice";
    const NAME: &str = "current_mirror";
    guard(ENGINE, NAME, || {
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
        let point = circuit
            .operating_point()
            .map_err(|error| error.to_string())?;
        let gate_voltage = point.voltage("gate").map_err(|error| error.to_string())?;
        let out_voltage = point.voltage("out").map_err(|error| error.to_string())?;
        let reference = (1.8 - gate_voltage) / 10_000.0;
        let copied = (1.8 - out_voltage) / 10_000.0;
        Ok(Check::relative(
            ENGINE,
            NAME,
            reference,
            copied,
            0.02,
            "load current of the mirror output device against the reference branch",
        ))
    })
}
