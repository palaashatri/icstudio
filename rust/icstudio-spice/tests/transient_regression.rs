//! Regression: a stored CMOS inverter biased at its switching point
//! (VIN = 0.9 V, VDD = 1.8 V, 1 pF load) run at dt = 1e-11 s through the
//! shared simulate path dimensions (W = L = 1, demo capacitances).
//!
//! With the charge-conservative capacitances stamped, the output node's
//! charge terms are ~(dQ/dV)/h ~ 1e9 S, so the voltage-source branch
//! currents are only resolvable to ~eps times the cancelling KCL row
//! scale (~1e-7 A here) even though every voltage is stationary to
//! ~1e-15 V. Judging the branch-current Newton step against
//! `abstol + reltol * |I|` alone therefore never converged; the branch
//! scale is now the connected KCL rows' term scale (the same scale the
//! residual check uses), while voltage tolerances are unchanged.

use icstudio_spice::{Circuit, MosfetModel};

#[test]
fn stored_inverter_at_switching_point_transient_converges() {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.voltage_source("VIN", input, ground, 0.9);
    circuit.mosfet(
        "MP",
        output,
        input,
        vdd,
        vdd,
        1.0,
        1.0,
        MosfetModel::pmos(0.4, 1.0e-3).with_demo_capacitances(),
    );
    circuit.mosfet(
        "MN",
        output,
        input,
        ground,
        ground,
        1.0,
        1.0,
        MosfetModel::nmos(0.4, 2.0e-3).with_demo_capacitances(),
    );
    circuit.capacitor("CL", output, ground, 1.0e-12);

    let operating_point = circuit.operating_point().unwrap();
    let expected_out = operating_point.voltage("out").unwrap();

    let result = circuit.transient(1.0e-11, 1.0e-9).unwrap();
    assert_eq!(result.times.len(), 101);
    // Both sources are constant, so the output must stay at the operating
    // point for the whole run (no spurious drift once steps are accepted).
    let out = result.trace("out").unwrap();
    for (index, value) in out.iter().enumerate() {
        assert!(
            (value - expected_out).abs() < 1e-6,
            "out[{index}] = {value} drifted from operating point {expected_out}"
        );
    }
}
