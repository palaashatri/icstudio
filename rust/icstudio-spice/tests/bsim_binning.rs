//! Stage-b acceptance tests for BSIM4 geometry/binning declarations and
//! selector named modes in the BSIM4-subset parser and binder.
//!
//! Census basis (real Sky130 first blocks, pinned in `bsim_deck.rs`):
//! both cards carry nonzero `LMIN`/`LMAX`/`WMIN`/`WMAX` and
//! `BINUNIT=2`, none of the nine `VTH0`/`K1`/`U0` binning coefficients
//! (`LVTH0`..`PU0`), and no `PMIN`/`PMAX`/`NOIMOD`. The subset therefore
//! stores the declarations (range/unit inert, zero coefficients inert)
//! and refuses any nonzero binning coefficient by name at bind time --
//! it implements no binning interpolation, so binding one would silently
//! drop it. Selector modes are accepted only where `0` is provably the
//! subset behaviour (see `parse_bsim4_model_card` docs).

use icstudio_models::{Bsim4Subset, DeviceModel, DeviceModelPackage, MosfetKind};
use icstudio_netlist::SpiceParser;
use icstudio_spice::netlist::parse_bsim4_model_card;
use icstudio_spice::{Element, from_netlist_with_model_package};

const CORE: &str = ".model nsub nmos LEVEL=54 VTH0=0.45 K1=0.55 ETA0=0.06 \
    NFACTOR=1.35 U0=410 VSAT=9.5e4 LAMBDA=0.03 W=3e-6 L=1.5e-6 TOXE=2.1e-9 \
    PHI=0.62 KT1=-0.0011 UTE=-1.6 UA=1e-9 RDS=25";

const DRIVER: &str = "bsim4 binning driver\n\
    .subckt driver in out vdd vss\n\
    RD vdd out 10k\n\
    M1 out in vss vss nsub w=2u l=1u\n\
    .ends driver\n";

fn bind(card: Bsim4Subset) -> Result<icstudio_spice::Circuit, icstudio_spice::SimError> {
    let netlist = SpiceParser::parse(DRIVER).unwrap();
    let package = DeviceModelPackage::new(
        "binning_pkg",
        false,
        vec![("nsub".to_string(), DeviceModel::Bsim4(card))],
    )
    .unwrap();
    from_netlist_with_model_package(&netlist, &package)
}

fn drive(circuit: &mut icstudio_spice::Circuit) {
    let vdd = circuit.node("vdd");
    let vss = circuit.node("vss");
    let input = circuit.node("in");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.voltage_source("VSS", vss, ground, 0.0);
    circuit.voltage_source("VIN", input, ground, 1.2);
}

/// Every core binning coefficient, with a setter by parameter name so
/// the binder loop below can exercise all nine spellings.
const COEFFICIENTS: [&str; 9] = [
    "LVTH0", "WVTH0", "PVTH0", "LK1", "WK1", "PK1", "LU0", "WU0", "PU0",
];

fn set_coefficient(card: &mut Bsim4Subset, name: &str, value: f64) {
    match name {
        "LVTH0" => card.lvth0 = value,
        "WVTH0" => card.wvth0 = value,
        "PVTH0" => card.pvth0 = value,
        "LK1" => card.lk1 = value,
        "WK1" => card.wk1 = value,
        "PK1" => card.pk1 = value,
        "LU0" => card.lu0 = value,
        "WU0" => card.wu0 = value,
        "PU0" => card.pu0 = value,
        other => panic!("unknown coefficient {other}"),
    }
}

#[test]
fn geometry_binunit_and_zero_coefficients_parse_and_store() {
    let text = format!(
        "{CORE} BINUNIT=2 LMIN=8e-6 LMAX=2.02e-5 WMIN=7e-6 WMAX=1.01e-3 \
         PMIN=0 PMAX=0 LVTH0=0 WVTH0=0 PVTH0=0 LK1=0 WK1=0 PK1=0 LU0=0 WU0=0 PU0=0"
    );
    let (_, card) = parse_bsim4_model_card(&text).unwrap();
    assert_eq!(card.binunit, Some(2.0));
    assert_eq!(card.lmin, Some(8.0e-6));
    assert_eq!(card.lmax, Some(2.02e-5));
    assert_eq!(card.wmin, Some(7.0e-6));
    assert_eq!(card.wmax, Some(1.01e-3));
    assert_eq!(card.pmin, Some(0.0));
    assert_eq!(card.pmax, Some(0.0));
    assert_eq!(card.binning_refusal(), None);
    card.validate().unwrap();
    // BINUNIT absent stays None (the historical default card).
    let (_, plain) = parse_bsim4_model_card(CORE).unwrap();
    assert_eq!(plain.binunit, None);
    assert_eq!(plain.lmin, None);
}

#[test]
fn zero_binning_binds_and_evaluates_bit_identically() {
    let (_, plain) = parse_bsim4_model_card(CORE).unwrap();
    let text = format!(
        "{CORE} BINUNIT=1 LMIN=8e-6 LMAX=2.02e-5 WMIN=7e-6 WMAX=1.01e-3 \
         IGCMOD=0 IGBMOD=0 RBODYMOD=0 TRNQSMOD=0 ACNQSMOD=0 RGATEMOD=0"
    );
    let (_, declared) = parse_bsim4_model_card(&text).unwrap();
    // Evaluator reads none of the declarations: bit-identical results.
    for (vgs, vds, vbs) in [(1.2, 0.9, 0.0), (0.4, 1.5, -0.3), (1.0, -0.5, -0.2)] {
        assert_eq!(
            declared.terminal_currents(vgs, vds, vbs),
            plain.terminal_currents(vgs, vds, vbs),
            "currents at ({vgs}, {vds}, {vbs})"
        );
        assert_eq!(
            declared.terminal_charges(vgs, vds, vbs),
            plain.terminal_charges(vgs, vds, vbs),
            "charges at ({vgs}, {vds}, {vbs})"
        );
    }
    // And the bound operating points agree exactly.
    let mut bound_declared = bind(declared).unwrap();
    let mut bound_plain = bind(plain).unwrap();
    drive(&mut bound_declared);
    drive(&mut bound_plain);
    assert_eq!(
        bound_declared.operating_point().unwrap().voltage("out"),
        bound_plain.operating_point().unwrap().voltage("out")
    );
}

#[test]
fn geometry_range_alone_is_inert_even_outside_the_declared_range() {
    // Documented stage-b rule: the stored range/conversion never gates
    // binding by itself; only a nonzero coefficient refuses.
    let text = format!("{CORE} BINUNIT=2 LMIN=10e-6 LMAX=20e-6 WMIN=10e-6 WMAX=20e-6");
    let (_, card) = parse_bsim4_model_card(&text).unwrap();
    let mut circuit = bind(card).unwrap();
    let bound = circuit
        .elements()
        .iter()
        .find_map(|element| match element {
            Element::Bsim4Mosfet { card, .. } => Some(*card),
            _ => None,
        })
        .expect("bound BSIM4 device");
    assert_eq!(bound.length, 1.0e-6);
    assert_eq!(bound.width, 2.0e-6);
    drive(&mut circuit);
    assert!(circuit.operating_point().is_ok());
}

#[test]
fn nonzero_binning_parses_into_the_card_but_the_binder_refuses_by_name() {
    for name in COEFFICIENTS {
        // Parser accepts and stores (never a silent drop at parse time).
        let text = format!("{CORE} BINUNIT=2 {name}=1e-8");
        let (_, card) = parse_bsim4_model_card(&text).unwrap();
        assert_eq!(card.binning_refusal().map(|(key, _)| key), Some(name));
        card.validate().unwrap();
        // Binder refuses, naming instance, model, coefficient and value.
        let error = bind(card).unwrap_err();
        assert!(
            error.0.contains("instance 'M1'")
                && error.0.contains("model 'nsub'")
                && error.0.contains(&format!("{name}={}", 1.0e-8))
                && error.0.contains("binning")
                && error.0.contains("silently drop"),
            "{name}: {error}"
        );
        // Programmatic cards take the same binder path.
        let mut programmatic = Bsim4Subset {
            ..Bsim4Subset::default()
        };
        set_coefficient(&mut programmatic, name, -2.5e-9);
        let error = bind(programmatic).unwrap_err();
        assert!(
            error.0.contains(&format!("{name}={}", -2.5e-9)),
            "{name} programmatic: {error}"
        );
    }
}

#[test]
#[should_panic(expected = "LVTH0=")]
fn builder_refuses_a_programmatic_nonzero_binning_card() {
    let mut circuit = icstudio_spice::Circuit::new();
    let card = Bsim4Subset {
        lvth0: 1.0e-8,
        ..Bsim4Subset::default()
    };
    circuit.bsim4_mosfet("M1", 0, 0, 0, 0, card);
}

#[test]
fn binunit_accepts_only_1_and_2() {
    for value in ["1", "2", "1.0", "2.0"] {
        let (_, card) =
            parse_bsim4_model_card(&format!(".model nsub nmos LEVEL=54 BINUNIT={value}")).unwrap();
        assert!(card.binunit == Some(1.0) || card.binunit == Some(2.0));
    }
    for value in ["0", "3", "1.5", "-1"] {
        let error = parse_bsim4_model_card(&format!(".model nsub nmos LEVEL=54 BINUNIT={value}"))
            .unwrap_err();
        assert!(
            error.0.contains(&format!("'BINUNIT={value}'")),
            "{value}: {error}"
        );
    }
    // Programmatic validation names BINUNIT the same way.
    let card = Bsim4Subset {
        binunit: Some(3.0),
        ..Bsim4Subset::default()
    };
    assert!(card.validate().unwrap_err().0.contains("BINUNIT"));
}

#[test]
fn geometry_validation_names_the_declared_range() {
    for (text, needle) in [
        (".model nsub nmos LEVEL=54 LMIN=-1e-6", "LMIN"),
        (".model nsub nmos LEVEL=54 LMIN=2e-5 LMAX=8e-6", "LMIN"),
        (".model nsub nmos LEVEL=54 WMAX=-1e-6", "WMAX"),
        (".model nsub nmos LEVEL=54 PMIN=2 PMAX=1", "PMIN"),
    ] {
        let error = parse_bsim4_model_card(text).unwrap_err();
        assert!(error.0.contains(needle), "{text}: {error}");
    }
}

#[test]
fn provably_off_selectors_at_zero_parse_to_the_subset_card() {
    let (_, without) = parse_bsim4_model_card(CORE).unwrap();
    for key in [
        "IGCMOD", "IGBMOD", "RBODYMOD", "TRNQSMOD", "ACNQSMOD", "RGATEMOD",
    ] {
        let text = format!("{CORE} {key}=0");
        let (_, with) = parse_bsim4_model_card(&text).unwrap();
        assert_eq!(with, without, "{key}=0");
        // A nonzero value of the same selector selects a mechanism the
        // subset does not implement and refuses by name.
        let error = parse_bsim4_model_card(&format!("{CORE} {key}=1")).unwrap_err();
        assert!(
            error.0.contains(&format!("'{key}=1'"))
                && error.0.contains(&format!("no {key} selector")),
            "{key}=1: {error}"
        );
    }
}

#[test]
fn remaining_selectors_refuse_every_value_by_name_with_reason() {
    // (selector, a card value): refused even at 0 where 0 is not
    // provably the subset equations (CAPMOD/MOBMOD/RDSMOD/...), and at
    // the Sky130 values where present.
    for (key, value) in [
        ("CAPMOD", "2"),
        ("CAPMOD", "3"),
        ("MOBMOD", "0"),
        ("MOBMOD", "1"),
        ("NOIMOD", "0"),
        ("FNOIMOD", "1"),
        ("FNOIMOD", "0"),
        ("TNOIMOD", "1"),
        ("TNOIMOD", "0"),
        ("RDSMOD", "0"),
        ("RDSMOD", "1"),
        ("DIOMOD", "1"),
        ("TEMPMOD", "0"),
        ("PERMOD", "1"),
        ("GEOMOD", "0"),
        ("RBODYMOD", "1"),
    ] {
        let error = parse_bsim4_model_card(&format!(".model nsub nmos LEVEL=54 {key}={value}"))
            .unwrap_err();
        assert!(
            error.0.contains(&format!("'{key}={value}'"))
                && error.0.contains(&format!("no {key} selector")),
            "{key}={value}: {error}"
        );
    }
}

#[test]
fn version_stays_refused() {
    // No version declared by the subset, so no VERSION value is a
    // provably-equivalent named mode (stage b does not change this).
    let error = parse_bsim4_model_card(".model nsub nmos LEVEL=54 VERSION=4.5").unwrap_err();
    assert!(
        error.0.contains("VERSION=4.5") && error.0.contains("declares no BSIM4 version"),
        "{error}"
    );
}

#[test]
fn pmos_binning_declarations_keep_the_kind_fold() {
    let (name, pmos) =
        parse_bsim4_model_card(".model psub pmos LEVEL=54 VTH0=-0.9 BINUNIT=1 LVTH0=0 IGCMOD=0")
            .unwrap();
    assert_eq!(name, "psub");
    assert_eq!(pmos.kind, MosfetKind::Pmos);
    assert_eq!(pmos.vth0, 0.9);
    assert_eq!(pmos.binunit, Some(1.0));
    let (_, nmos) =
        parse_bsim4_model_card(".model psub nmos LEVEL=54 VTH0=0.9 BINUNIT=1 LVTH0=0 IGCMOD=0")
            .unwrap();
    for (vgs, vds, vbs) in [(1.2, 0.9, 0.0), (0.8, 0.3, -0.4)] {
        assert_eq!(
            pmos.drain_current(-vgs, -vds, -vbs),
            -nmos.drain_current(vgs, vds, vbs),
            "PMOS mirror at ({vgs}, {vds}, {vbs})"
        );
    }
    // A nonzero coefficient on a PMOS card refuses at the binder too.
    let (_, pmos_binned) =
        parse_bsim4_model_card(".model psub pmos LEVEL=54 VTH0=-0.9 WVTH0=1e-7").unwrap();
    let renamed = Bsim4Subset { ..pmos_binned };
    assert_eq!(renamed.binning_refusal(), Some(("WVTH0", 1.0e-7)));
    let error = bind(renamed).unwrap_err();
    assert!(error.0.contains(&format!("WVTH0={}", 1.0e-7)), "{error}");
}
