//! Acceptance tests for the BSIM4-subset PMOS polarity mirror (spike 1 of
//! conformance staging).
//!
//! The mirror lives inside the card (`Bsim4Subset::kind`, reusing the
//! Level-1 `MosfetKind`): a PMOS card evaluates the n-channel equations
//! on `(Vsg, Vsd, Vsb)` and negates currents and terminal charges, with
//! the capacitance matrix unchanged (sign squared) -- the Level-1
//! `physical_charges` precedent replicated for BSIM charges. Because
//! the mirror is in `icstudio-models`, every consumer agrees: the
//! operating-point and AC stamps (`bsim4_operating_point`), transient
//! charge stamps (`stamp_bsim4_charges`), harmonic balance (which calls
//! `terminal_charges` directly), and the noise arms (which call
//! `bsim4_operating_point`).
//!
//! `vth0` is a threshold *magnitude* for both polarities (the Level-1
//! convention): the demo PMOS card therefore carries the same positive
//! 0.45 V as the NMOS card, and the text parser stores the magnitude of
//! a conventional negative PMOS `VTH0` spelling. The NMOS evaluation is
//! bit-identical to before (the `Nmos` arm is the historical code path);
//! that is pinned by the pre-existing suites, which stay unmodified.

use icstudio_models::{Bsim4Subset, DeviceModel, DeviceModelPackage, MosfetKind};
use icstudio_netlist::SpiceParser;
use icstudio_spice::netlist::parse_bsim4_model_card;
use icstudio_spice::{Circuit, Complex, Element, NoiseParameters, from_netlist_with_model_package};

fn demo_card(name: &str) -> Bsim4Subset {
    match DeviceModelPackage::open_demo_bsim4().device(name) {
        Some(DeviceModel::Bsim4(card)) => *card,
        other => panic!("open_demo_bsim4 must declare a {name} BSIM4 card: {other:?}"),
    }
}

/// The mirror pair used at library level: the demo NMOS card dressed
/// with series resistance (exercises the forward-frame residual solve,
/// which must not double-mirror) -- overlaps/junctions are already on
/// the demo card -- and its PMOS twin, equal except for `kind`.
fn mirror_pair() -> (Bsim4Subset, Bsim4Subset) {
    let nmos = Bsim4Subset {
        rds: 25.0,
        ..demo_card("nmos")
    };
    let pmos = Bsim4Subset {
        kind: MosfetKind::Pmos,
        ..nmos
    };
    (nmos, pmos)
}

/// Forward-frame biases `(Vgs, Vds, Vbs)` spanning on/off, linear/
/// saturation, reverse `Vds`, and body bias both ways.
const BIASES: [(f64, f64, f64); 6] = [
    (1.2, 0.9, 0.0),
    (0.9, 0.3, -0.4),
    (0.2, 1.5, -0.2),
    (1.4, -0.5, -0.5),
    (0.4, 0.05, 0.3),
    (-0.3, 0.8, -1.0),
];

#[test]
fn library_currents_mirror_exactly() {
    // Gate (i), library level: PMOS Id at mirrored physical biases
    // (-Vgs, -Vds, -Vbs) == -NMOS Id at (Vgs, Vds, Vbs), rel <= 1e-12.
    // The PMOS path calls the identical n-channel evaluation on the
    // identical forward inputs and negates, and the derivative steps
    // depend only on magnitudes, so the relation is in fact bit-exact;
    // assert that stronger statement (it subsumes the 1e-12 gate).
    let (nmos, pmos) = mirror_pair();
    for (vgs, vds, vbs) in BIASES {
        let n_id = nmos.drain_current(vgs, vds, vbs);
        let p_id = pmos.drain_current(-vgs, -vds, -vbs);
        assert_eq!(
            p_id, -n_id,
            "Id mirror at ({vgs}, {vds}, {vbs}): pmos {p_id} vs nmos {n_id}"
        );
        let n = nmos.terminal_currents(vgs, vds, vbs);
        let p = pmos.terminal_currents(-vgs, -vds, -vbs);
        assert_eq!(p.id, -n.id, "terminal id at ({vgs}, {vds}, {vbs})");
        // gm/gds/gmb are derivatives of a negated current w.r.t. negated
        // biases: the signs cancel, so they are already physical.
        assert_eq!(p.gm, n.gm, "gm at ({vgs}, {vds}, {vbs}): {p:?} vs {n:?}");
        assert_eq!(p.gds, n.gds, "gds at ({vgs}, {vds}, {vbs})");
        assert_eq!(p.gmb, n.gmb, "gmb at ({vgs}, {vds}, {vbs})");
    }
    // On-state physical gm is positive for the PMOS card (raising Vg
    // toward Vs reduces the hole current toward zero from below).
    let on = pmos.terminal_currents(-1.2, -0.9, 0.0);
    assert!(on.id < 0.0 && on.gm > 0.0, "PMOS on-state: {on:?}");
}

#[test]
fn library_charges_mirror_and_conserve() {
    // Gate (ii): PMOS charge conservation (the NMOS pattern), plus the
    // Level-1-consistent mirror: every terminal charge negated, the
    // capacitance matrix unchanged.
    let (nmos, pmos) = mirror_pair();
    for (vgs, vds, vbs) in BIASES {
        let n = nmos.terminal_charges(vgs, vds, vbs);
        let p = pmos.terminal_charges(-vgs, -vds, -vbs);
        assert_eq!(p.qd, -n.qd, "qd at ({vgs}, {vds}, {vbs})");
        assert_eq!(p.qg, -n.qg, "qg at ({vgs}, {vds}, {vbs})");
        assert_eq!(p.qs, -n.qs, "qs at ({vgs}, {vds}, {vbs})");
        assert_eq!(p.qb, -n.qb, "qb at ({vgs}, {vds}, {vbs})");
        assert_eq!(p.capacitance, n.capacitance, "capacitance mirror");
        let total = p.qd + p.qg + p.qs + p.qb;
        assert!(
            total.abs() <= 1e-12 * p.qg.abs().max(1e-18),
            "PMOS charge not conserved at ({vgs}, {vds}, {vbs}): sum {total} ({p:?})"
        );
    }
    // On-state PMOS gate charge is negative (holes), NMOS positive.
    let p_on = pmos.terminal_charges(-1.2, -0.9, 0.0);
    let n_on = nmos.terminal_charges(1.2, 0.9, 0.0);
    assert!(
        p_on.qg < 0.0 && n_on.qg > 0.0,
        "on-state Qg signs: pmos {} nmos {}",
        p_on.qg,
        n_on.qg
    );
    // Qg magnitude grows with Vsg for the PMOS card (sweep physical Vgs
    // downward from zero, i.e. Vsg upward), mirroring the NMOS sweep.
    let mut previous = f64::INFINITY;
    for step in 0..=20 {
        let vsg = step as f64 * 0.05;
        let charges = pmos.terminal_charges(-vsg, -0.4, 0.1);
        assert!(
            charges.qg <= previous + 1e-30,
            "PMOS Qg must not rise as Vsg grows at {vsg}: {previous} -> {}",
            charges.qg
        );
        previous = charges.qg;
    }
    assert!(previous < 0.0, "swept PMOS device must carry gate charge");
}

/// Resistive-load common-source NMOS stage: `vdd`=1.8, `in`=0.8,
/// RD `vdd->out`, M1 drain=`out`, gate=`in`, source/bulk=gnd.
fn nmos_stage(ac: bool) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    if ac {
        circuit.voltage_source_ac("VIN", input, ground, 0.8, Complex::real(1.0));
    } else {
        circuit.voltage_source("VIN", input, ground, 0.8);
    }
    circuit.resistor("RD", vdd, output, 10_000.0);
    circuit.bsim4_mosfet("M1", output, input, ground, ground, demo_card("nmos"));
    circuit
}

/// Exact mirror image of [`nmos_stage`] under `phi(V) = 1.8 - V`
/// applied to every node voltage (ground included, which lands on the
/// 1.8 V rail): source/bulk=`vdd`, RD `out->gnd`, `in`=1.8-0.8=1.0.
fn pmos_stage(ac: bool) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    if ac {
        circuit.voltage_source_ac("VIN", input, ground, 1.0, Complex::real(1.0));
    } else {
        circuit.voltage_source("VIN", input, ground, 1.0);
    }
    circuit.resistor("RD", output, ground, 10_000.0);
    circuit.bsim4_mosfet("M1", output, input, vdd, vdd, demo_card("pmos"));
    circuit
}

#[test]
fn circuit_operating_point_mirrors_under_voltage_negation() {
    // Gate (i), circuit level, and the OP half of gate (iii). Under
    // phi(V)=1.8-V every terminal difference negates, so the PMOS
    // device currents are the negated NMOS currents and KCL carries
    // over with all currents negated: the exact expected relation is
    // Vout_pmos = 1.8 - Vout_nmos (both solves are Newton-accurate to
    // the moderate-mode band 1e-9 + 1e-6*|V|, so the relation holds to
    // a few 1e-9; the assert prints the actual difference).
    let nmos_point = nmos_stage(false).operating_point().unwrap();
    let pmos_point = pmos_stage(false).operating_point().unwrap();
    let out_n = nmos_point.voltage("out").unwrap();
    let out_p = pmos_point.voltage("out").unwrap();
    let expected_p = 1.8 - out_n;
    let diff = (out_p - expected_p).abs();
    assert!(
        diff <= 1e-6 * 1.8,
        "OP mirror: out_nmos {out_n}, out_pmos {out_p}, expected {expected_p}, \
         actual |diff| {diff:e}"
    );
    // Same relation at the input node (pinned by its source, exact).
    assert_eq!(pmos_point.voltage("in").unwrap(), 1.0);
    assert_eq!(nmos_point.voltage("in").unwrap(), 0.8);
    println!("OP mirror: out_nmos={out_n} out_pmos={out_p} |diff|={diff:e}");
}

#[test]
fn circuit_ac_gain_mirrors_and_stays_inverting() {
    // Gate (iii): small-signal perturbations also negate under phi, so
    // delta_Vout_pmos = -delta_Vout_nmos and delta_Vin_pmos =
    // -delta_Vin_nmos, hence the voltage gains are *equal* (both
    // inverting common-source gains). A sign error in the PMOS gm
    // mirror would flip the PMOS gain positive and fail this.
    let gain_n = nmos_stage(true).ac(1.0e3).unwrap().voltage("out").unwrap();
    let gain_p = pmos_stage(true).ac(1.0e3).unwrap().voltage("out").unwrap();
    assert!(
        gain_n.re < 0.0 && gain_n.magnitude() > 0.0 && gain_n.magnitude().is_finite(),
        "NMOS gain must invert: {gain_n:?}"
    );
    assert!(
        gain_p.re < 0.0 && gain_p.magnitude() > 0.0 && gain_p.magnitude().is_finite(),
        "PMOS gain must invert: {gain_p:?}"
    );
    let rel = (gain_p - gain_n).magnitude() / gain_n.magnitude();
    assert!(
        rel <= 1e-6,
        "AC gain mirror: nmos {gain_n:?} pmos {gain_p:?} rel diff {rel:e}"
    );
    println!("AC mirror: gain_nmos={gain_n:?} gain_pmos={gain_p:?} rel={rel:e}");
}

#[test]
fn circuit_white_noise_mirrors() {
    // Gate (vi): white-only noise (KF=0) on the mirrored stages. The
    // device white PSD is 4kT*gamma*gm with gm already physical and
    // equal at mirrored biases (pinned bit-exactly at library level
    // above), RD thermal PSDs transfer with equal magnitude under phi,
    // and the gains are equal, so output and input-referred densities
    // must match to the OP/linearisation tolerance.
    let parameters = NoiseParameters {
        flicker_kf: 0.0,
        ..NoiseParameters::default()
    };
    let n = nmos_stage(false)
        .noise_with_parameters("out", "VIN", 1.0e3, 1.0e6, 4, &parameters)
        .unwrap();
    let p = pmos_stage(false)
        .noise_with_parameters("out", "VIN", 1.0e3, 1.0e6, 4, &parameters)
        .unwrap();
    assert_eq!(n.frequencies, p.frequencies);
    let mut max_rel_out = 0.0f64;
    let mut max_rel_in = 0.0f64;
    for (index, (&fn_, &fp)) in n.frequencies.iter().zip(&p.frequencies).enumerate() {
        assert_eq!(fn_, fp);
        let rel_out =
            (p.output_density[index] - n.output_density[index]).abs() / n.output_density[index];
        let rel_in =
            (p.input_referred[index] - n.input_referred[index]).abs() / n.input_referred[index];
        max_rel_out = max_rel_out.max(rel_out);
        max_rel_in = max_rel_in.max(rel_in);
        assert!(
            n.output_density[index] > 0.0 && p.output_density[index] > 0.0,
            "white density positive at {fn_} Hz: nmos {} pmos {}",
            n.output_density[index],
            p.output_density[index]
        );
    }
    assert!(
        max_rel_out <= 1e-5 && max_rel_in <= 1e-5,
        "white-noise mirror: max rel out {max_rel_out:e}, in {max_rel_in:e} \
         (nmos {:?} pmos {:?})",
        n.output_density,
        p.output_density
    );
    println!(
        "noise mirror: max rel out={max_rel_out:e} in={max_rel_in:e} densities={:?}",
        n.output_density
    );
}

#[test]
fn transient_charges_mirror() {
    // Transient half of gate (ii) at circuit level: the charge stamp
    // (`stamp_bsim4_charges`) must apply the same mirror. NMOS gate
    // pulse 0->1.2 with RD pull-up; PMOS mirror pulse 1.8->0.6 (= phi
    // of the NMOS pulse) with RD to ground. The load capacitor mirrors
    // to the rail: NMOS `out->gnd` maps under phi to PMOS `out->vdd`.
    // Expected: Vout_pmos(t) = 1.8 - Vout_nmos(t) at every sample, to
    // the transient Newton tolerance (assert prints the actual max).
    fn stage(pmos: bool) -> Circuit {
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, 1.8);
        if pmos {
            circuit.voltage_pulse("VIN", input, ground, 1.8, 0.6, 0.0, 1.0e-10, 1.0e-6, 0.0);
            circuit.resistor("RD", output, ground, 10_000.0);
            circuit.bsim4_mosfet("M1", output, input, vdd, vdd, demo_card("pmos"));
            circuit.capacitor("CL", output, vdd, 1.0e-12);
        } else {
            circuit.voltage_pulse("VIN", input, ground, 0.0, 1.2, 0.0, 1.0e-10, 1.0e-6, 0.0);
            circuit.resistor("RD", vdd, output, 10_000.0);
            circuit.bsim4_mosfet("M1", output, input, ground, ground, demo_card("nmos"));
            circuit.capacitor("CL", output, ground, 1.0e-12);
        }
        circuit
    }
    let n = stage(false).transient(1.0e-11, 1.0e-8).unwrap();
    let p = stage(true).transient(1.0e-11, 1.0e-8).unwrap();
    assert_eq!(n.times, p.times);
    let out_n = n.trace("out").unwrap();
    let out_p = p.trace("out").unwrap();
    assert_eq!(out_n.len(), out_p.len());
    let mut max_diff = 0.0f64;
    for (index, (&vn, &vp)) in out_n.iter().zip(out_p.iter()).enumerate() {
        let diff = (vp - (1.8 - vn)).abs();
        max_diff = max_diff.max(diff);
        assert!(
            diff <= 1e-6 * 1.8,
            "transient mirror sample {index} t={}: nmos {vn} pmos {vp} diff {diff:e}",
            n.times[index]
        );
    }
    // The trace must actually move (the pulse turns the device on).
    assert!(
        (out_n[out_n.len() - 1] - out_n[0]).abs() > 0.1,
        "NMOS trace must switch: {out_n:?}"
    );
    println!("transient mirror: max |diff|={max_diff:e}");
}

#[test]
fn parser_and_binder_accept_pmos() {
    // Text path: type token routes `kind`; negative PMOS VTH0 stored as
    // magnitude; the parsed card binds through a package by name and
    // evaluates as a PMOS (source to the rail, gate pulled down turns
    // it on, output pulled up through RD-to-ground).
    let (name, card) = parse_bsim4_model_card(
        ".model psub pmos LEVEL=54 VTH0=-0.45 K1=0.5 U0=400 TOXE=2e-9 \
         CGSO=2e-10 CGDO=2e-10 CJ=1e-3",
    )
    .unwrap();
    assert_eq!(name, "psub");
    assert_eq!(card.kind, MosfetKind::Pmos);
    assert_eq!(card.vth0, 0.45);
    card.validate().unwrap();

    let text = "pmos deck\n\
        .subckt top in out vdd vss\n\
        M1 out in vdd vdd psub w=2u l=1u\n\
        .ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let package =
        DeviceModelPackage::new("pmos_deck", false, vec![(name, DeviceModel::Bsim4(card))])
            .unwrap();
    let mut bound = from_netlist_with_model_package(&netlist, &package).unwrap();
    let bound_card = bound
        .elements()
        .iter()
        .find_map(|element| match element {
            Element::Bsim4Mosfet { card, .. } => Some(*card),
            _ => None,
        })
        .expect("the netlist MOSFET is bound as a BSIM4 device");
    assert_eq!(bound_card.kind, MosfetKind::Pmos);
    assert_eq!(bound_card.width, 2.0e-6);
    assert_eq!(bound_card.length, 1.0e-6);

    // The same card built programmatically must give the same OP.
    let mut reference = Circuit::new();
    let vdd = reference.node("vdd");
    let input = reference.node("in");
    let output = reference.node("out");
    let ground = reference.ground();
    reference.voltage_source("VDD", vdd, ground, 1.8);
    reference.voltage_source("VIN", input, ground, 0.6);
    reference.resistor("RD", output, ground, 10_000.0);
    reference.bsim4_mosfet(
        "M1",
        output,
        input,
        vdd,
        vdd,
        Bsim4Subset {
            width: 2.0e-6,
            length: 1.0e-6,
            ..card
        },
    );

    let vdd_b = bound.node("vdd");
    let in_b = bound.node("in");
    bound.voltage_source("VDD", vdd_b, bound.ground(), 1.8);
    bound.voltage_source("VIN", in_b, bound.ground(), 0.6);
    // RD to ground through the structural node `out` (the binder's RD
    // is absent in the deck above; add it programmatically on the
    // bound circuit so both circuits share the topology).
    let out_b = bound.node("out");
    bound.resistor("RD", out_b, bound.ground(), 10_000.0);

    let bound_point = bound.operating_point().unwrap();
    let reference_point = reference.operating_point().unwrap();
    let bound_out = bound_point.voltage("out").unwrap();
    let reference_out = reference_point.voltage("out").unwrap();
    assert!(
        (bound_out - reference_out).abs() <= 1e-9 * reference_out.abs().max(1.0),
        "bound {bound_out} vs programmatic {reference_out}"
    );
    // Vsg = 1.2 V: the PMOS is on and pulls `out` well above ground.
    assert!(bound_out > 0.9, "PMOS on must pull out up: {bound_out}");
    println!("binder PMOS OP: out={bound_out}");
}

#[test]
fn demo_package_pmos_binds_by_name() {
    // The demo package declares both polarities; a `pmos` instance
    // binds (this is the path the historical unknown-model test
    // exercised in reverse -- see `bsim4.rs`).
    let text = "pmos demo\n\
        .subckt top in out vdd vss\n\
        M1 out in vdd vdd pmos w=2u l=1u\n\
        .ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let circuit =
        from_netlist_with_model_package(&netlist, &DeviceModelPackage::open_demo_bsim4()).unwrap();
    let card = circuit
        .elements()
        .iter()
        .find_map(|element| match element {
            Element::Bsim4Mosfet { card, .. } => Some(*card),
            _ => None,
        })
        .expect("demo pmos binds as a BSIM4 device");
    assert_eq!(card.kind, MosfetKind::Pmos);
    assert_eq!(card.vth0, demo_card("nmos").vth0);
}
