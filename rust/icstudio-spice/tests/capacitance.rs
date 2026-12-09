//! Gate/junction capacitance regressions (issue #21, capacitance half):
//! a capacitively loaded inverter's delay is positive and grows with load,
//! operating-point/DC results are unchanged by the (DC-open) capacitances,
//! and the BSIM4 subset carries equivalent terminal charges. The last
//! test pins the documented limitation that AC analysis stays
//! conductive-only for device charges (`icstudio-models`).
//!
//! Cards built by `MosfetModel::nmos/pmos` are capacitance-free; the demo
//! cards below apply `with_demo_capacitances()`. Widths/lengths are in
//! metres here, matching netlist binding (`w=10u`), so the instance
//! charges scale as `Cox·W·L`, `CGS0·W` and `CJ·W·(1 µm)`.

use icstudio_models::{Bsim4Subset, DeviceModel, DeviceModelPackage};
use icstudio_spice::{Circuit, Complex, MosfetModel};

const VDD: f64 = 1.8;

fn nmos(demo: bool) -> MosfetModel {
    let card = MosfetModel::nmos(0.4, 2.0e-4);
    if demo {
        card.with_demo_capacitances()
    } else {
        card
    }
}

fn pmos(demo: bool) -> MosfetModel {
    let card = MosfetModel::pmos(0.4, 1.0e-4);
    if demo {
        card.with_demo_capacitances()
    } else {
        card
    }
}

/// CMOS inverter (PMOS drawn 2:1 to match the demo kp ratio) with a pulsed
/// input starting at 0 and an optional discrete load capacitor.
fn inverter(demo: bool, load: Option<f64>) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, VDD);
    circuit.voltage_pulse("VIN", input, ground, 0.0, VDD, 0.0, 5.0e-11, 1.0e-6, 0.0);
    circuit.mosfet("MP", output, input, vdd, vdd, 20.0e-6, 1.0e-6, pmos(demo));
    circuit.mosfet(
        "MN",
        output,
        input,
        ground,
        ground,
        10.0e-6,
        1.0e-6,
        nmos(demo),
    );
    if let Some(load) = load {
        circuit.capacitor("CL", output, ground, load);
    }
    circuit
}

/// First interpolated crossing of `level` by `values` (either direction).
fn crossing(times: &[f64], values: &[f64], level: f64) -> f64 {
    for pair in times.windows(2).zip(values.windows(2)) {
        let (t0, t1) = (pair.0[0], pair.0[1]);
        let (v0, v1) = (pair.1[0], pair.1[1]);
        if (v0 - level) * (v1 - level) <= 0.0 && v1 != v0 {
            return t0 + (t1 - t0) * (level - v0) / (v1 - v0);
        }
    }
    panic!("no crossing of {level}");
}

/// Input-to-output propagation delay at the 50% level for a rising input.
fn inverter_delay(demo: bool, load: Option<f64>) -> f64 {
    let result = inverter(demo, load).transient(1.0e-11, 2.0e-8).unwrap();
    let input_crossing = crossing(&result.times, result.trace("in").unwrap(), VDD / 2.0);
    let output_crossing = crossing(&result.times, result.trace("out").unwrap(), VDD / 2.0);
    output_crossing - input_crossing
}

#[test]
fn capacitively_loaded_inverter_delay_is_positive_and_grows_with_load() {
    // No explicit load at all: the intrinsic gate/junction charges alone
    // must produce a measurable delay (before this fix the transient was
    // a series of DC solves and the delay was zero).
    let intrinsic_only = inverter_delay(true, None);
    let loaded_1pf = inverter_delay(true, Some(1.0e-12));
    let loaded_10pf = inverter_delay(true, Some(10.0e-12));
    assert!(
        intrinsic_only > 2.0e-11,
        "intrinsic delay must exceed two 10 ps steps: {intrinsic_only:e}"
    );
    assert!(
        loaded_1pf > intrinsic_only,
        "1 pF load must slow the edge: {loaded_1pf:e} vs {intrinsic_only:e}"
    );
    assert!(
        loaded_10pf > loaded_1pf,
        "10 pF load must slow the edge further: {loaded_10pf:e} vs {loaded_1pf:e}"
    );

    // The capacitance-free cards switch essentially immediately, which
    // also proves the delay above comes from the device charges.
    let bare = inverter_delay(false, None);
    assert!(
        bare < intrinsic_only,
        "bare-card delay {bare:e} must be below intrinsic delay {intrinsic_only:e}"
    );
    assert!(
        bare <= 5.0e-11,
        "bare cards have no timing of their own: {bare:e}"
    );
}

#[test]
fn operating_point_and_dc_sweep_are_unchanged_by_capacitances() {
    let build = |demo: bool| {
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, VDD);
        circuit.voltage_source("VIN", input, ground, 0.9);
        circuit.mosfet("MP", output, input, vdd, vdd, 20.0e-6, 1.0e-6, pmos(demo));
        circuit.mosfet(
            "MN",
            output,
            input,
            ground,
            ground,
            10.0e-6,
            1.0e-6,
            nmos(demo),
        );
        circuit.capacitor("CL", output, ground, 1.0e-12);
        circuit
    };
    // Capacitors are open at DC, so every DC number must agree whether
    // or not the cards carry charges (here to Newton tolerance).
    let demo_sweep = build(true).dc_sweep("VIN", 0.0, VDD, 0.05).unwrap();
    let bare_sweep = build(false).dc_sweep("VIN", 0.0, VDD, 0.05).unwrap();
    assert_eq!(demo_sweep.len(), bare_sweep.len());
    for ((vin, demo_point), (_, bare_point)) in demo_sweep.iter().zip(&bare_sweep) {
        for node in ["in", "out", "vdd"] {
            let difference =
                (demo_point.voltage(node).unwrap() - bare_point.voltage(node).unwrap()).abs();
            assert!(
                difference < 1e-9,
                "DC at Vin={vin} node {node} changed by {difference:e} with capacitances"
            );
        }
    }
}

fn bsim4_card(dressed: bool) -> Bsim4Subset {
    match DeviceModelPackage::open_demo_bsim4().device("nmos") {
        Some(DeviceModel::Bsim4(card)) => {
            let mut card = *card;
            if !dressed {
                card.cgso = 0.0;
                card.cgdo = 0.0;
                card.cj = 0.0;
            }
            card
        }
        other => panic!("open_demo_bsim4 must declare an nmos card: {other:?}"),
    }
}

/// Common-source BSIM4 stage: gate pulse 0 -> 1.2 V, resistive pull-up.
fn bsim4_stage(card: Bsim4Subset, load: Option<f64>) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, VDD);
    circuit.voltage_pulse("VIN", input, ground, 0.0, 1.2, 0.0, 1.0e-10, 1.0e-6, 0.0);
    circuit.resistor("RD", vdd, output, 10_000.0);
    circuit.bsim4_mosfet("M1", output, input, ground, ground, card);
    if let Some(load) = load {
        circuit.capacitor("CL", output, ground, load);
    }
    circuit
}

#[test]
fn bsim4_subset_transient_delay_comes_from_its_terminal_charges() {
    let delay = |load: Option<f64>| {
        let result = bsim4_stage(bsim4_card(true), load)
            .transient(1.0e-11, 1.0e-8)
            .unwrap();
        let input_crossing = crossing(&result.times, result.trace("in").unwrap(), 0.6);
        crossing(&result.times, result.trace("out").unwrap(), VDD / 2.0) - input_crossing
    };
    let intrinsic_only = delay(None);
    let loaded = delay(Some(1.0e-12));
    assert!(
        intrinsic_only > 0.0,
        "BSIM4 subset charges must delay the edge: {intrinsic_only:e}"
    );
    assert!(
        loaded > intrinsic_only,
        "discrete load must add delay on top of the device charges: \
         {loaded:e} vs {intrinsic_only:e}"
    );

    // Operating point is identical with the overlap/junction charges
    // stripped (the intrinsic Cox charge is likewise DC-open).
    let dressed = bsim4_stage(bsim4_card(true), None)
        .operating_point()
        .unwrap();
    let stripped = bsim4_stage(bsim4_card(false), None)
        .operating_point()
        .unwrap();
    assert!(
        (dressed.voltage("out").unwrap() - stripped.voltage("out").unwrap()).abs() < 1e-9,
        "BSIM4 operating point changed by its capacitances"
    );
}

#[test]
fn ac_analysis_is_conductive_only_for_device_charges() {
    // Documented limitation (see `icstudio-models` Level-1 charges): the
    // AC matrix does not stamp gate/junction susceptances, so a
    // capacitated stage and a bare stage have identical AC gain at every
    // frequency. Pinning that here keeps the limitation explicit.
    let stage = |demo: bool| {
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source_ac("VDD", vdd, ground, VDD, Complex::ZERO);
        circuit.voltage_source_ac("VIN", input, ground, 0.9, Complex::real(1.0));
        circuit.resistor("RD", vdd, output, 2_000.0);
        circuit.mosfet(
            "M1",
            output,
            input,
            ground,
            ground,
            10.0e-6,
            1.0e-6,
            nmos(demo),
        );
        circuit
    };
    for frequency in [1.0e3, 1.0e9] {
        let gain = |demo: bool| stage(demo).ac(frequency).unwrap().voltage("out").unwrap();
        let (dressed, bare) = (gain(true), gain(false));
        assert!(
            (dressed.re - bare.re).abs() < 1e-9 && (dressed.im - bare.im).abs() < 1e-9,
            "AC at {frequency:e} Hz must ignore device charges: {dressed:?} vs {bare:?}"
        );
        assert!(
            dressed.magnitude() > 0.0 && dressed.magnitude().is_finite(),
            "AC gain must stay finite: {dressed:?}"
        );
    }
}
