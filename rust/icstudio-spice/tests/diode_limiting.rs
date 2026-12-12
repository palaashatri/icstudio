//! Bare current-source -> diode operating point after pnjlim-style
//! junction-voltage limiting in the Newton stamp path.
//!
//! Regression: without limiting, the first Newton step from 0 across a
//! current source into a diode is ~I/gmin (~1e9 V); the evaluator then
//! caps its exponential at `vcrit` (flat current, ~zero true derivative)
//! and the relative voltage tolerance (`reltol * |v|`) falsely accepts
//! the absurd point (measured vd ~7.2e8 V vs the closed form below).
//! The Slice-A netlist binder test worked around this with a parallel
//! 1 Mohm resistor; these fixtures have no parallel resistor at all.

use std::collections::BTreeMap;

use icstudio_netlist::SpiceParser;
use icstudio_spice::{AccuracyMode, Circuit, DiodeModel, from_netlist, parse_diode_model_card};

/// Critical voltage of `model` at the nominal temperature, computed
/// exactly as the evaluator does: `vt * ln(vt / (sqrt(2) * Is))` with
/// `vt = N * Vt` and `Is` the (temperature-adjusted) saturation current.
fn vcrit(model: &DiodeModel) -> f64 {
    let vt = model.emission * model.thermal_voltage;
    vt * (vt / (2.0_f64.sqrt() * model.saturation_current)).ln()
}

/// Closed-form bare-diode voltage for a forced current `i_src`:
/// invert the Shockley law, `Vd = N*Vt*ln(Id/Is + 1)`. The engine's
/// 1e-12 gmin shunt draws `Vd * 1e-12` A (~1e-12 of the forced 1 mA
/// here), moving Vd by ~`Vt * gmin * Vd / Id` ~ 2e-11 V, far inside
/// every band asserted below, so the plain closed form applies.
fn expected_vd(model: &DiodeModel, i_src: f64) -> f64 {
    let vt = model.emission * model.thermal_voltage;
    vt * (i_src / model.saturation_current + 1.0).ln()
}

/// Derived Newton band of an accuracy mode at `expected`: the step
/// tolerance `vntol + reltol * |expected|` (`AccuracySettings`).
fn newton_band(mode: AccuracyMode, expected: f64) -> f64 {
    let settings = mode.settings();
    settings.vntol + settings.reltol * expected.abs()
}

/// Bare topology built directly: 1 mA current source into the diode
/// anode, cathode grounded, no parallel resistor.
fn bare_diode_circuit(model: DiodeModel) -> Circuit {
    let mut circuit = Circuit::new();
    let out = circuit.node("out");
    let ground = circuit.ground();
    circuit.current_source("I1", out, ground, 1e-3);
    circuit.diode("D1", out, ground, model);
    circuit
}

fn assert_bare_diode(mode: AccuracyMode, model: DiodeModel, vd: f64) {
    let expected = expected_vd(&model, 1e-3);
    let band = newton_band(mode, expected);
    let vc = vcrit(&model);
    let vt = model.emission * model.thermal_voltage;
    assert!(
        vd.abs() < vc + vt,
        "{mode}: vd {vd} must be sane (< vcrit {vc} + vt {vt}); \
         expected closed form {expected}"
    );
    assert!(
        (vd - expected).abs() <= band,
        "{mode}: vd {vd} vs closed form {expected} outside the derived \
         Newton band {band}"
    );
}

#[test]
fn bare_current_source_diode_op_converges_to_closed_form() {
    let model = DiodeModel::default();
    let circuit = bare_diode_circuit(model);
    for mode in [AccuracyMode::Liberal, AccuracyMode::Moderate] {
        let point = circuit
            .operating_point_with_accuracy(mode)
            .unwrap_or_else(|failure| panic!("{mode}: bare diode OP failed: {}", failure.error));
        let vd = point.solution.voltage("out").unwrap();
        assert_bare_diode(mode, model, vd);
    }
    // The default operating point (Moderate) must agree as well.
    let vd = circuit.operating_point().unwrap().voltage("out").unwrap();
    assert_bare_diode(AccuracyMode::Moderate, model, vd);
}

#[test]
fn bare_diode_op_scales_with_emission_coefficient() {
    // N = 1.5: vt and vcrit both scale with the emission coefficient,
    // and the closed form moves to ~0.982 V.
    let model = DiodeModel {
        emission: 1.5,
        ..DiodeModel::default()
    };
    let circuit = bare_diode_circuit(model);
    for mode in [AccuracyMode::Liberal, AccuracyMode::Moderate] {
        let point = circuit
            .operating_point_with_accuracy(mode)
            .unwrap_or_else(|failure| panic!("{mode}: bare diode OP failed: {}", failure.error));
        let vd = point.solution.voltage("out").unwrap();
        assert_bare_diode(mode, model, vd);
    }
}

#[test]
fn netlist_bare_diode_op_converges_to_closed_form() {
    // The Slice-A binder fixture without its parallel 1 Mohm resistor:
    // a bare current-source -> diode node bound from a netlist.
    let text = "diode detector\n.subckt top out 0\nI1 out 0 1m\nD1 out 0 dmod\n.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let (_, card) = parse_diode_model_card(".model dmod D (IS=1e-14 N=1)").unwrap();
    let models = BTreeMap::from([("dmod".to_string(), card)]);
    let circuit = from_netlist(&netlist, &BTreeMap::new(), &models).unwrap();
    let vd = circuit.operating_point().unwrap().voltage("out").unwrap();
    assert_bare_diode(AccuracyMode::Moderate, DiodeModel::default(), vd);
}
