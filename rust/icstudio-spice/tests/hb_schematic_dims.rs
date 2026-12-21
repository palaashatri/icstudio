//! Regression evidence for the stored-schematic MOSFET HB failure
//! recorded at the CLI PNoise slice (b2efc57 deviation): a schematic
//! common-source stage whose MOSFET instance carried no `w`/`l`
//! parameters failed HB at the first continuation stage with a best
//! residual ratio of about 9.7e5, while the equivalent netlist deck
//! (`nmos w=1u l=1u`) converged.
//!
//! Measured root cause (this file prints the bound parameters):
//! schematic flattening does not merge structural-package device
//! defaults, so a MOSFET instance with no `w`/`l` reaches the binder
//! with no dimensions and takes the binder's documented historical
//! Level-1 default `w = l = 1.0` (metres). At `W/L = 1` the
//! conduction bias is identical to the deck (`beta`, OP voltages and
//! the sine waveform are bit-identical across paths), but the
//! charge-bearing demo card scales terminal charges with
//! `Cox * W * L`: 1.73e-2 F for the 1 m x 1 m default device versus
//! 1.73e-14 F for the deck's 1 um x 1 um device -- a factor of 1e12
//! in displacement current. The same dimensions with a bare
//! (capacitance-free) card converge, which isolates the charge area
//! (not fetlim/conduction overshoot) as the mechanism. The fix at
//! fixture level is to spell `w`/`l` on the schematic instance, as
//! the deck does; the second test pins that the two spellings then
//! bound to the same HB solution.

use std::collections::BTreeMap;

use icstudio_models::{DeviceModel, DeviceModelPackage};
use icstudio_netlist::SpiceParser;
use icstudio_spice::{AccuracyMode, Circuit, Element, HbOptions, MosfetModel, from_netlist};

fn hb_options() -> HbOptions {
    HbOptions {
        period: 1.0e-3,
        harmonics: 5,
        max_newton_iterations: 25,
        max_evaluations: 1000,
    }
}

/// The CLI PNoise MOSFET deck text, verbatim.
const DECK_CS: &str = "pnoise mosfet stage\n\
     .subckt top in out vdd 0\n\
     VDD vdd 0 3.3\n\
     VIN in 0 0 waveform=sine:1.0,0.3,1k,0,0\n\
     RD vdd out 1k\n\
     M1 out in 0 0 nmos w=1u l=1u\n\
     CL out 0 1p\n\
     .ends top\n";

/// The netlister-emitted form of the same stage as a stored
/// schematic: instance names carry the primitive designator prefix,
/// the sine rides the `waveform` parameter, and `mosfet_params`
/// stands for whatever `w`/`l` tokens the schematic instance
/// spelled (empty for the failing fixture).
fn schematic_cs(mosfet_params: &str) -> String {
    format!(
        "ICStudio flattened netlist mosfetstage\n\
         .subckt mosfetstage in out\n\
         V_VDD vdd 0 3.3\n\
         V_VIN in 0 0 waveform=sine:1.0,0.3,1k,0,0\n\
         R_RD vdd out 1k\n\
         M_MN out in 0 0 nmos{mosfet_params}\n\
         C_CL out 0 1p\n\
         .ends mosfetstage\n"
    )
}

fn demo_level1_models() -> BTreeMap<String, MosfetModel> {
    // The `bind_circuit` all-Level-1 branch: cards from the
    // `open_demo_level1` model package keyed by model name.
    let package = DeviceModelPackage::open_demo_level1();
    let mut models = BTreeMap::new();
    for name in ["nmos", "pmos"] {
        if let Some(DeviceModel::Level1(card)) = package.device(name) {
            models.insert(name.to_string(), *card);
        }
    }
    models
}

fn bind(text: &str) -> Circuit {
    let netlist = SpiceParser::parse(text).expect("structural netlist parses");
    from_netlist(&netlist, &demo_level1_models(), &BTreeMap::new())
        .expect("all-Level-1 binding succeeds")
}

/// `(width, length, beta, Cox*W*L)` of the single MOSFET element,
/// printed by the tests for the measurement record.
fn mosfet_dims(circuit: &Circuit) -> (f64, f64, f64, f64) {
    let mut found = None;
    for element in circuit.elements() {
        if let Element::Mosfet {
            width,
            length,
            model,
            ..
        } = element
        {
            println!(
                "bound MOSFET: w={width:e} l={length:e} kp={:e} vto={:e} \
                 cox={:e} CoxWL={:e} beta={:e} has_capacitances={}",
                model.kp,
                model.vto,
                model.cox,
                model.cox * width * length,
                model.kp * width / length,
                model.has_capacitances(),
            );
            found = Some((
                *width,
                *length,
                model.kp * width / length,
                model.cox * width * length,
            ));
        }
        if let Element::VoltageSource { waveform, .. } = element {
            println!("bound waveform: {waveform:?}");
        }
    }
    found.expect("exactly the one MOSFET is inspected first")
}

#[test]
fn deck_stage_converges_and_schematic_without_dims_fails_on_charge_area() {
    // Deck path: explicit w=1u l=1u.
    let deck = bind(DECK_CS);
    let (w, l, beta, coxwl) = mosfet_dims(&deck);
    assert_eq!((w, l), (1e-6, 1e-6), "deck dimensions");
    let op = deck.operating_point().expect("deck OP converges");
    let vout = op.voltage("out").expect("out node");
    // Saturation bias: Vgs = 1.0 (sine offset), Vth = 0.4, so
    // Id = 0.5 * beta * 0.6^2 = 0.36 mA and Vout = 3.3 - 0.36 = 2.94 V;
    // gm(sat) = beta * Vov = 1.2e-3 S (lambda = 0 on the demo card).
    println!("deck OP V(out)={vout:e} implied gm={:e}", beta * 0.6);
    assert!((vout - 2.94).abs() < 1e-5, "deck OP V(out)={vout:e}");
    let deck_hb = deck
        .harmonic_balance(&hb_options(), AccuracyMode::Moderate)
        .expect("deck HB converges");
    println!(
        "deck HB: newton={} residual={:e} tail={:e}",
        deck_hb.newton_iterations, deck_hb.residual_ratio, deck_hb.tail_ratio
    );
    assert!(deck_hb.residual_ratio <= 1.0, "{deck_hb:?}");

    // Schematic path, no w/l spelled: binder default 1.0 x 1.0 m.
    let schem = bind(&schematic_cs(""));
    let (w2, l2, beta2, coxwl2) = mosfet_dims(&schem);
    println!(
        "schematic-no-dims: beta ratio={:e} CoxWL ratio={:e}",
        beta2 / beta,
        coxwl2 / coxwl
    );
    assert_eq!((w2, l2), (1.0, 1.0), "binder default dimensions");
    assert_eq!(beta2, beta, "W/L = 1 on both paths: same conduction");
    assert!(
        (coxwl2 / coxwl - 1e12).abs() / 1e12 < 1e-9,
        "charge area ratio {}",
        coxwl2 / coxwl
    );
    let schem_op = schem.operating_point().expect("schematic OP converges");
    assert_eq!(
        schem_op.voltage("out").unwrap(),
        vout,
        "OP is dimension-ratio only: identical bias on both paths"
    );
    let failure = schem
        .harmonic_balance(&hb_options(), AccuracyMode::Moderate)
        .expect_err("1 m x 1 m demo-capacitance device must refuse HB");
    let message = failure.to_string();
    println!("schematic-no-dims HB failure: {message}");
    assert!(
        message.contains("line search did not converge"),
        "{message}"
    );
    assert!(message.contains("harmonics = 1"), "{message}");
    assert!(message.contains("9.9"), "{message}");

    // Same 1 m x 1 m dimensions, bare card: conduction path is fine,
    // so the failure above is the charge term, not fetlim absence.
    let mut bare = Circuit::new();
    let (vdd, inp, out, ground) = (
        bare.node("vdd"),
        bare.node("in"),
        bare.node("out"),
        bare.ground(),
    );
    bare.voltage_source("VDD", vdd, ground, 3.3);
    bare.voltage_waveform(
        "VIN",
        inp,
        ground,
        icstudio_spice::Waveform::Sine {
            offset: 1.0,
            amplitude: 0.3,
            frequency: 1.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    bare.resistor("RD", vdd, out, 1_000.0);
    bare.mosfet(
        "M1",
        out,
        inp,
        ground,
        ground,
        1.0,
        1.0,
        MosfetModel::nmos(0.4, 2.0e-3),
    );
    bare.capacitor("CL", out, ground, 1.0e-12);
    let bare_hb = bare
        .harmonic_balance(&hb_options(), AccuracyMode::Moderate)
        .expect("bare card at binder-default dims converges");
    println!(
        "bare-card HB: newton={} residual={:e}",
        bare_hb.newton_iterations, bare_hb.residual_ratio
    );
}

#[test]
fn schematic_with_explicit_dims_matches_deck_hb() {
    let deck = bind(DECK_CS);
    let schem = bind(&schematic_cs(" w=1u l=1u"));
    let (w, l, _, _) = mosfet_dims(&schem);
    assert_eq!((w, l), (1e-6, 1e-6), "explicit schematic dimensions");
    let deck_hb = deck
        .harmonic_balance(&hb_options(), AccuracyMode::Moderate)
        .expect("deck HB converges");
    let schem_hb = schem
        .harmonic_balance(&hb_options(), AccuracyMode::Moderate)
        .expect("schematic HB converges with explicit w/l");
    println!(
        "schematic HB: newton={} residual={:e}",
        schem_hb.newton_iterations, schem_hb.residual_ratio
    );
    assert_eq!(
        schem_hb.newton_iterations, deck_hb.newton_iterations,
        "same bound circuit shape: same iteration count"
    );
    let (deck_out, schem_out) = (
        deck_hb.trace("out").unwrap(),
        schem_hb.trace("out").unwrap(),
    );
    let worst = deck_out
        .iter()
        .zip(schem_out.iter())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0_f64, f64::max);
    println!("deck-vs-schematic HB out trace worst diff = {worst:e}");
    assert!(worst <= 1e-9, "HB traces diverge by {worst:e}");
}
