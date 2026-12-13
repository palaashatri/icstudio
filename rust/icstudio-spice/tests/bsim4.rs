//! Acceptance tests for the BSIM4-class subset inside the native engine: a
//! diode-connected bias point, a resistor-load inverter DC sweep, its AC gain,
//! reverse-mode symmetry, and netlist binding through a device-model package.

use icstudio_models::{Bsim4Subset, DeviceModel, DeviceModelPackage};
use icstudio_netlist::SpiceParser;
use icstudio_spice::{Circuit, Complex, Element, from_netlist_with_model_package};

/// The n-channel card of the clean-room demo package.
fn card() -> Bsim4Subset {
    match DeviceModelPackage::open_demo_bsim4().device("nmos") {
        Some(DeviceModel::Bsim4(card)) => *card,
        other => panic!("open_demo_bsim4 must declare an nmos BSIM4 card: {other:?}"),
    }
}

fn close(actual: f64, expected: f64, relative: f64, label: &str) {
    let tolerance = relative * expected.abs().max(1e-15);
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: expected {expected}, got {actual}"
    );
}

/// VDD drives `vdd`, VIN drives `in`, RD loads `out`, and M1 is an n-channel
/// driver whose gate is `in`.
fn inverter(vdd: f64, rd: f64, input_dc: f64) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd_node = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd_node, ground, vdd);
    circuit.voltage_source("VIN", input, ground, input_dc);
    circuit.resistor("RD", vdd_node, output, rd);
    circuit.bsim4_mosfet("M1", output, input, ground, ground, card());
    circuit
}

#[test]
fn bsim4_diode_connected_operating_point_converges() {
    let mut circuit = Circuit::new();
    let node = circuit.node("n");
    let ground = circuit.ground();
    circuit.voltage_source("V1", node, ground, 1.2);
    circuit.bsim4_mosfet("M1", node, node, ground, ground, card());

    let point = circuit.operating_point().unwrap();
    close(point.voltage("n").unwrap(), 1.2, 1e-12, "drain/gate node");

    let currents = card().terminal_currents(1.2, 1.2, 0.0);
    assert!(currents.id > 0.0, "on device must conduct: {currents:?}");
    assert!(currents.gm > 0.0, "gm must be positive: {currents:?}");
    // The source branch supplies the drain current, so its branch current is
    // the negative of Id under the MNA sign convention.
    close(
        point.branch_current(0),
        -currents.id,
        1e-6,
        "source current",
    );
}

#[test]
fn bsim4_inverter_dc_sweep_converges_and_switches() {
    let circuit = inverter(1.8, 10_000.0, 0.0);
    let sweep = circuit.dc_sweep("VIN", 0.0, 1.8, 0.02).unwrap();
    assert_eq!(sweep.len(), 91, "0.02 V steps over 1.8 V");
    let output = |vin: f64| {
        sweep
            .iter()
            .find(|(value, _)| (*value - vin).abs() < 1e-9)
            .map(|(_, solution)| solution.voltage("out").unwrap())
            .unwrap_or_else(|| panic!("missing sweep point {vin}"))
    };
    let (low, middle, high) = (output(0.0), output(0.9), output(1.8));
    assert!(low > 1.7, "input low must hold the output high: {low}");
    assert!(high < 0.2, "input high must pull the output low: {high}");
    assert!(
        low > middle && middle > high,
        "the transfer curve must fall monotonically: {low} > {middle} > {high}"
    );
}

#[test]
fn bsim4_inverter_ac_gain_is_finite_and_inverting() {
    let mut circuit = Circuit::new();
    let vdd_node = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("VDD", vdd_node, ground, 1.8, Complex::ZERO);
    circuit.voltage_source_ac("VIN", input, ground, 0.8, Complex::real(1.0));
    circuit.resistor("RD", vdd_node, output, 10_000.0);
    circuit.bsim4_mosfet("M1", output, input, ground, ground, card());

    let gain = circuit.ac(1.0e3).unwrap().voltage("out").unwrap();
    assert!(
        gain.magnitude().is_finite(),
        "gain must be finite: {gain:?}"
    );
    assert!(gain.magnitude() > 0.0, "gain must be non-zero: {gain:?}");
    assert!(
        gain.re < 0.0,
        "a common-source stage must invert (negative real gain): {gain:?}"
    );
}

/// With drain and source exchanged and the same terminal voltages, the card's
/// internal reverse mode must produce the mirrored current.
#[test]
fn bsim4_reverse_mode_mirrors_the_forward_solution() {
    let mut forward = Circuit::new();
    let drain = forward.node("d");
    let gate = forward.node("g");
    let ground = forward.ground();
    forward.voltage_source("VD", drain, ground, 0.8);
    forward.voltage_source("VG", gate, ground, 1.2);
    forward.bsim4_mosfet("M1", drain, gate, ground, ground, card());
    let forward = forward.operating_point().unwrap();

    let mut reverse = Circuit::new();
    let source = reverse.node("s");
    let gate = reverse.node("g");
    let ground = reverse.ground();
    reverse.voltage_source("VS", source, ground, 0.8);
    reverse.voltage_source("VG", gate, ground, 1.2);
    // Drain at ground, source at 0.8 V: Vds = -0.8 V. Bulk stays at ground,
    // exactly as in the forward circuit, so the forward frame sees Vbs = 0.
    reverse.bsim4_mosfet("M1", ground, gate, source, ground, card());
    let reverse = reverse.operating_point().unwrap();

    // Both sources drive the terminal where the current enters the device
    // (drain forward, source in reverse), so their branch currents carry the
    // same sign and magnitude.
    close(
        reverse.branch_current(0),
        forward.branch_current(0),
        1e-6,
        "mirrored source current",
    );
    assert!(forward.branch_current(0) < 0.0);
}

const DRIVER: &str = "bsim4 driver\n\
.subckt driver in out vdd vss\n\
M1 out in vss vss nmos w=2u l=1u\n\
.ends driver\n";

#[test]
fn netlist_binds_bsim4_cards_from_a_model_package() {
    let netlist = SpiceParser::parse(DRIVER).unwrap();
    let package = DeviceModelPackage::open_demo_bsim4();
    let mut circuit = from_netlist_with_model_package(&netlist, &package).unwrap();

    let card = circuit
        .elements()
        .iter()
        .find_map(|element| match element {
            Element::Bsim4Mosfet { card, .. } => Some(*card),
            _ => None,
        })
        .expect("the netlist MOSFET is bound as a BSIM4 device");
    // Instance parameters override the package card dimensions.
    close(card.width, 2.0e-6, 1e-12, "instance width");
    close(card.length, 1.0e-6, 1e-12, "instance length");

    let vdd = circuit.node("vdd");
    let vss = circuit.node("vss");
    let input = circuit.node("in");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.voltage_source("VSS", vss, ground, 0.0);
    circuit.voltage_source("VIN", input, ground, 1.8);
    let point = circuit.operating_point().unwrap();
    assert!(point.voltage("out").unwrap() < 0.2);

    // An unknown model name is an error, never a default. (The demo
    // package now declares a `pmos` card as well -- see
    // `open_demo_bsim4` -- so the unknown-name check uses a name that
    // is in neither polarity.)
    let unknown = SpiceParser::parse(&DRIVER.replace("nmos", "nosuchmodel")).unwrap();
    let error = from_netlist_with_model_package(&unknown, &package).unwrap_err();
    assert!(error.0.contains("nosuchmodel"), "{}", error.0);
}
