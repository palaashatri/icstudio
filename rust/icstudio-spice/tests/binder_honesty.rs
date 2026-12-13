//! Binder-honesty gates: netlist binding must name what it refuses instead
//! of silently dropping parameters or defaults, and must turn deck values
//! that used to panic builder asserts (or a clamp deep in the diode
//! evaluator) into named errors.
//!
//! Each audit repro below asserts a NAMED error (never a panic):
//! R=0 / C<0 decks, MOSFET w=0, uppercase `W=`/`L=`/`WAVEFORM=` binding for
//! real, an unknown `m=2` parameter naming the allowed set, a hand-built
//! diode card with `emission=-1` failing the operating point by name,
//! `LAMBDA=-1` Level-1 cards rejected as invalid, and negative pulse/sine
//! waveform timings named by `parse_waveform`.

use std::collections::BTreeMap;

use icstudio_netlist::SpiceParser;
use icstudio_spice::{
    Circuit, DiodeModel, Element, MosfetModel, Waveform, from_netlist, parse_level1_model_card,
    parse_waveform,
};

fn mosfet_models() -> BTreeMap<String, MosfetModel> {
    let mut models = BTreeMap::new();
    models.insert("nmos".to_string(), MosfetModel::nmos(0.4, 1e-3));
    models.insert("pmos".to_string(), MosfetModel::pmos(0.4, 2e-3));
    models
}

fn bind_error(body: &str) -> String {
    let text = format!("binder honesty\n.subckt top in out vdd vss\n{body}\n.ends top\n");
    let netlist = SpiceParser::parse(&text).unwrap();
    from_netlist(&netlist, &mosfet_models(), &BTreeMap::new())
        .unwrap_err()
        .to_string()
}

fn bind(body: &str) -> Circuit {
    let text = format!("binder honesty\n.subckt top in out vdd vss\n{body}\n.ends top\n");
    let netlist = SpiceParser::parse(&text).unwrap();
    from_netlist(&netlist, &mosfet_models(), &BTreeMap::new()).unwrap()
}

#[test]
fn zero_and_negative_resistor_and_capacitor_decks_are_named_not_panics() {
    for (body, needle) in [
        ("R1 in out 0\nC1 out 0 1u", "non-positive resistance (R=0)"),
        ("R1 in out -1k", "non-positive resistance"),
        (
            "R1 in out 1k\nC1 out 0 -1u",
            "non-positive capacitance (C=-0.000001)",
        ),
        ("R1 in out 1k\nC1 out 0 0", "non-positive capacitance (C=0)"),
    ] {
        let error = bind_error(body);
        let instance = if body.contains("R1 in out 0") || body.contains("-1k") {
            "R1"
        } else {
            "C1"
        };
        assert!(
            error.contains(&format!("instance '{instance}'")) && error.contains(needle),
            "{body:?}: expected named instance + {needle:?}, got: {error}"
        );
    }
}

#[test]
fn zero_and_negative_mosfet_dimensions_are_named_not_panics() {
    for (body, needle) in [
        (
            "M1 out in vdd vss nmos w=0 l=1u",
            "non-positive MOSFET dimensions (W=0, L=0.000001)",
        ),
        (
            "M1 out in vdd vss nmos w=1u l=-2u",
            "non-positive MOSFET dimensions",
        ),
    ] {
        let error = bind_error(body);
        assert!(
            error.contains("instance 'M1'") && error.contains(needle),
            "{body:?}: expected named MOSFET dimensions error, got: {error}"
        );
    }
}

#[test]
fn uppercase_w_and_l_bind_the_deck_dimensions_not_the_defaults() {
    // Audit repro: deck W=10u L=2u silently bound w=1.0 l=1.0 (the
    // defaults) because the exact-key lowercase lookup missed. SPICE is
    // case-insensitive, so the uppercase modules must win now.
    let circuit = bind("M1 out in vdd vss nmos W=10u L=2u\nV1 in 0 1.8");
    let mosfet = circuit
        .elements()
        .iter()
        .find_map(|element| match element {
            Element::Mosfet { width, length, .. } => Some((*width, *length)),
            _ => None,
        })
        .expect("bound circuit carries the MOSFET");
    assert!(
        (mosfet.0 - 10e-6).abs() <= 1e-18 && (mosfet.1 - 2e-6).abs() <= 1e-18,
        "W=/L= must bind the deck values (10u, 2u), got {mosfet:?}"
    );
}

#[test]
fn uppercase_waveform_binds_the_pulse_not_dc() {
    // Audit repro: WAVEFORM= uppercase fell through to the DC binding.
    let circuit = bind("V1 in 0 0 WAVEFORM=pulse:0,1.8,1n,1n,2n,4n\nR1 in out 1k");
    let waveform = circuit
        .elements()
        .iter()
        .find_map(|element| match element {
            Element::VoltageSource { waveform, .. } => Some(waveform.clone()),
            _ => None,
        })
        .expect("bound circuit carries the voltage source");
    assert!(
        matches!(waveform, Some(Waveform::Pulse { .. })),
        "WAVEFORM= uppercase must bind a pulse, got DC: {waveform:?}"
    );
}

#[test]
fn unknown_instance_parameters_are_named_with_the_allowed_set() {
    // MOSFET: m=2 (multiplicity) is not read by this binder; it must be a
    // named error listing the allowed w/l set, never silently dropped.
    let error = bind_error("M1 out in vdd vss nmos w=2u l=1u m=2");
    assert!(
        error.contains("instance 'M1' (mosfet) has unknown parameter 'm'")
            && error.contains("allowed parameters are: w, l"),
        "unknown m=2 must name the MOSFET allowed set, got: {error}"
    );

    // Resistor: no instance parameters are read at all.
    let error = bind_error("R1 in out 1k tc1=1e-3");
    assert!(
        error.contains("instance 'R1' (resistor) has unknown parameter 'tc1'")
            && error.contains("allowed parameters are: (none)"),
        "unknown tc1 must name the empty resistor allowed set, got: {error}"
    );

    // Source: an unchecked bound param outside waveform/ac/acphase.
    let error = bind_error("V1 in 0 1 distof1=1m");
    assert!(
        error.contains("instance 'V1' (voltage_source) has unknown parameter 'distof1'")
            && error.contains("allowed parameters are: waveform, ac, acphase"),
        "unknown distof1 must name the source allowed set, got: {error}"
    );
}

#[test]
fn hand_built_diode_cards_fail_the_operating_point_by_name_not_by_clamp_panic() {
    for (card, needle) in [
        (
            DiodeModel {
                emission: -1.0,
                ..DiodeModel::default()
            },
            "emission coefficient N must be finite and positive, got -1",
        ),
        (
            DiodeModel {
                saturation_current: -1e-14,
                ..DiodeModel::default()
            },
            "saturation current IS must be finite and positive",
        ),
        (
            DiodeModel {
                emission: 0.0,
                ..DiodeModel::default()
            },
            "emission coefficient N must be finite and positive, got 0",
        ),
    ] {
        let mut circuit = Circuit::new();
        let out = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("V1", out, ground, 1.0);
        circuit.diode("D1", out, ground, card);
        let error = circuit.operating_point().unwrap_err().to_string();
        assert!(
            error.contains("diode 'D1' has an invalid card") && error.contains(needle),
            "invalid diode card must be named at solve entry, got: {error}"
        );
    }
}

#[test]
fn negative_lambda_and_gamma_cards_are_invalid() {
    let base = MosfetModel::nmos(0.4, 1e-3);
    assert!(base.is_valid(), "constructor card stays valid");
    assert!(
        !MosfetModel {
            lambda: -1.0,
            ..base
        }
        .is_valid(),
        "LAMBDA=-1 must be rejected"
    );
    assert!(
        !MosfetModel {
            gamma: -0.5,
            ..base
        }
        .is_valid(),
        "GAMMA=-0.5 must be rejected"
    );
    // The .model parser inherits the rejection through is_valid.
    let error = parse_level1_model_card(".model nch NMOS (VTO=0.4 KP=1m LAMBDA=-1)")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("level-1 model 'nch' is not a valid card"),
        "LAMBDA=-1 .model card must be refused by name, got: {error}"
    );
}

#[test]
fn negative_pulse_and_sine_timings_are_named() {
    // Pulse: a negative delay (and a negative period) are degenerate.
    let error = parse_waveform("pulse:0,1.8,-1n,1n,1n,2n,4n")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("pulse waveform delay time must be finite and non-negative"),
        "negative pulse delay must be named, got: {error}"
    );
    let error = parse_waveform("pulse:0,1.8,0,1n,1n,2n,-4n")
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("pulse waveform period time must be finite and non-negative"),
        "negative pulse period must be named, got: {error}"
    );

    // Zero timings stay legal: the zero-period single pulse and zero
    // rise/fall edges are established fixture spellings.
    assert!(parse_waveform("pulse:0,100u,0,0,2n,0").is_ok());
    assert!(parse_waveform("pulse:0,1,0,0,10m,20m").is_ok());

    // Sine: negative frequency and negative damping are named.
    let error = parse_waveform("sine:0,1,-1k,0,0").unwrap_err().to_string();
    assert!(
        error.contains("sine waveform frequency must be finite and positive, got -1000"),
        "negative sine frequency must be named, got: {error}"
    );
    let error = parse_waveform("sine:0,1,1k,0,-2").unwrap_err().to_string();
    assert!(
        error.contains("sine waveform damping must be finite and non-negative, got -2"),
        "negative sine damping must be named, got: {error}"
    );
}
