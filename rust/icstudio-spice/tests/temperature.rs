//! Temperature corners: a circuit/request temperature reaches only the
//! evaluators that consume one (BSIM4-subset card, Verilog-A
//! `$temperature`/`$vt`, noise thermal terms), is absent by default with
//! historical results and run ids preserved, and is rejected when invalid.
//! Level-1, diode, and linear elements define no temperature dependence
//! and must not move.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_models::{BOLTZMANN_CONSTANT, Bsim4Subset, ELECTRON_CHARGE, NOMINAL_TEMPERATURE_K};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_spice::{
    Circuit, DiodeModel, MosfetModel, SimulationRequest, parse_verilog_a, run_simulation,
};

const HOT_K: f64 = 350.0;

fn close(actual: f64, expected: f64, relative: f64, label: &str) {
    let tolerance = relative * expected.abs().max(1e-15);
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: expected {expected}, got {actual}"
    );
}

/// BSIM4-subset card with the mobility exponent neutralised, so the hot
/// shift is the documented `KT1`-only threshold shift
/// `dVth = KT1 (T - TNOM) < 0`: at fixed bias the hot drain current must
/// rise, by the amount the card's own equations give.
fn threshold_card() -> Bsim4Subset {
    Bsim4Subset {
        kt1: -2.0e-3,
        ute: 0.0,
        ..Bsim4Subset::default()
    }
}

/// Diode-connected BSIM4 device at a fixed 1.2 V bias; the voltage source's
/// branch current is `-Id` (see `tests/bsim4.rs`).
fn bsim4_bias(card: Bsim4Subset) -> Circuit {
    let mut circuit = Circuit::new();
    let node = circuit.node("n");
    let ground = circuit.ground();
    circuit.voltage_source("V1", node, ground, 1.2);
    circuit.bsim4_mosfet("M1", node, node, ground, ground, card);
    circuit
}

fn bsim4_id_at(card: Bsim4Subset, temperature_k: Option<f64>) -> f64 {
    // The card's own current equation at the fixed bias, evaluated with the
    // card at the corner temperature, independently of the engine's stamps.
    let corner = Bsim4Subset {
        temperature_k: temperature_k.unwrap_or(card.temperature_k),
        ..card
    };
    corner.drain_current(1.2, 1.2, 0.0)
}

#[test]
fn bsim4_drain_current_follows_the_kt1_threshold_shift() {
    let card = threshold_card();
    // The documented shift itself, computed from the card fields.
    let expected_shift = card.kt1 * (HOT_K - NOMINAL_TEMPERATURE_K);
    let hot_card = Bsim4Subset {
        temperature_k: HOT_K,
        ..card
    };
    close(
        hot_card.threshold_voltage(0.0, 0.0) - card.threshold_voltage(0.0, 0.0),
        expected_shift,
        1e-12,
        "KT1 threshold shift",
    );

    let cold = bsim4_bias(card).operating_point().unwrap();
    let expected_cold = bsim4_id_at(card, None);
    close(-cold.branch_current(0), expected_cold, 1e-6, "nominal Id");

    let mut hot = bsim4_bias(card);
    hot.set_temperature_k(Some(HOT_K)).unwrap();
    let hot = hot.operating_point().unwrap();
    close(
        -hot.branch_current(0),
        bsim4_id_at(card, Some(HOT_K)),
        1e-6,
        "hot Id",
    );
    assert!(
        -hot.branch_current(0) > expected_cold,
        "a KT1-lowered threshold must raise Id at fixed bias: hot {} vs cold {expected_cold}",
        -hot.branch_current(0)
    );
}

#[test]
fn absent_temperature_preserves_card_temperature_and_nominal_matches_absent() {
    // A card already at a non-nominal temperature keeps it when the circuit
    // temperature is absent (nothing is stomped to nominal)...
    let hot_card = Bsim4Subset {
        temperature_k: HOT_K,
        ..threshold_card()
    };
    let point = bsim4_bias(hot_card).operating_point().unwrap();
    close(
        -point.branch_current(0),
        bsim4_id_at(hot_card, None),
        1e-6,
        "card-temperature Id with absent circuit temperature",
    );

    // ...and an explicit nominal circuit temperature on a nominal card is
    // bit-identical to an absent one (same adjusted card, same stamps).
    let absent = bsim4_bias(threshold_card()).operating_point().unwrap();
    let mut nominal = bsim4_bias(threshold_card());
    nominal
        .set_temperature_k(Some(NOMINAL_TEMPERATURE_K))
        .unwrap();
    let nominal = nominal.operating_point().unwrap();
    assert_eq!(nominal.branch_current(0), absent.branch_current(0));
}

/// `I(p,n) <+ $temperature * 1e-6 + $vt * 1e-2`: a constant current sink
/// whose value is the documented `$temperature` (K) and `$vt = kT/q` (V).
const TEMPERATURE_SINK: &str = "\
module temp_sink(p, n);
  analog begin
    I(p,n) <+ $temperature * 0.000001 + $vt * 0.01;
  end
endmodule
";

/// 1 mA pushed into `out`, a 1 kohm load to ground, and the temperature
/// sink to ground, so KCL gives `V(out) = R (1e-3 - I_sink(T))` exactly.
fn temperature_sink_circuit(with_capacitor: bool) -> Circuit {
    let module = parse_verilog_a(TEMPERATURE_SINK).unwrap();
    let mut circuit = Circuit::new();
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.current_source("I1", output, ground, 1e-3);
    circuit.resistor("R1", output, ground, 1000.0);
    if with_capacitor {
        circuit.capacitor("C1", output, ground, 1e-6);
    }
    circuit
        .verilog_a("X1", &module, &[(0, output), (1, ground)], &BTreeMap::new())
        .unwrap();
    circuit
}

fn expected_sink_voltage(temperature_k: f64) -> f64 {
    let vt = BOLTZMANN_CONSTANT * temperature_k / ELECTRON_CHARGE;
    let sink = temperature_k * 1e-6 + vt * 0.01;
    1000.0 * (1e-3 - sink)
}

#[test]
fn verilog_a_temperature_and_vt_follow_the_circuit_temperature() {
    let absent = temperature_sink_circuit(false).operating_point().unwrap();
    close(
        absent.voltage("out").unwrap(),
        expected_sink_voltage(NOMINAL_TEMPERATURE_K),
        1e-8,
        "absent temperature (nominal 300.15 K)",
    );

    let mut hot = temperature_sink_circuit(false);
    hot.set_temperature_k(Some(HOT_K)).unwrap();
    let hot = hot.operating_point().unwrap();
    close(
        hot.voltage("out").unwrap(),
        expected_sink_voltage(HOT_K),
        1e-8,
        "hot $temperature/$vt at 350 K",
    );
    assert!(
        hot.voltage("out").unwrap() < absent.voltage("out").unwrap(),
        "a hotter sink must pull the node down"
    );

    // The transient stamp path (backward-Euler companion options and the
    // dynamic-operator commit) carries the same temperature: the loaded
    // node settles on the same analytic voltage (RC tau = 1 ms).
    let mut settling = temperature_sink_circuit(true);
    settling.set_temperature_k(Some(HOT_K)).unwrap();
    let solution = settling.transient(4e-5, 8e-3).unwrap();
    let last = *solution.traces["out"].last().unwrap();
    close(
        last,
        expected_sink_voltage(HOT_K),
        5e-3,
        "hot transient settle",
    );
}

#[test]
fn level1_and_diode_ignore_the_circuit_temperature_exactly() {
    // Level-1 card: no temperature field, no temperature term in the
    // primitive, so the whole solve is bit-identical at any temperature.
    let level1 = |temperature_k: Option<f64>| {
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, 1.8);
        circuit.voltage_source("VIN", input, ground, 0.9);
        circuit.resistor("RD", vdd, output, 10_000.0);
        circuit.mosfet(
            "M1",
            output,
            input,
            ground,
            ground,
            2.0e-6,
            1.0e-6,
            MosfetModel::nmos(0.4, 2e-3).with_demo_capacitances(),
        );
        circuit.set_temperature_k(temperature_k).unwrap();
        circuit.operating_point().unwrap().voltage("out").unwrap()
    };
    assert_eq!(level1(Some(HOT_K)), level1(None));

    // Diode: the card's explicit `thermal_voltage` governs, not the
    // circuit temperature.
    let diode = |temperature_k: Option<f64>| {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("V1", input, ground, 5.0);
        circuit.resistor("R1", input, output, 1000.0);
        circuit.diode("D1", output, ground, DiodeModel::default());
        circuit.set_temperature_k(temperature_k).unwrap();
        circuit.operating_point().unwrap().voltage("out").unwrap()
    };
    assert_eq!(diode(Some(HOT_K)), diode(None));
}

#[test]
fn noise_thermal_terms_follow_the_circuit_temperature() {
    // Resistor-only noise: every density is proportional to `4 k T`, and
    // the operating point (hence every transfer impedance) is unchanged,
    // so doubling the temperature doubles every density exactly.
    let noise_at = |temperature_k: Option<f64>| {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VIN", input, ground, 1.0);
        circuit.resistor("R1", input, output, 1000.0);
        circuit.resistor("R2", output, ground, 1000.0);
        circuit.set_temperature_k(temperature_k).unwrap();
        circuit.noise("out", "VIN", 1e3, 1e9, 2).unwrap()
    };
    let nominal = noise_at(None);
    let doubled = noise_at(Some(2.0 * NOMINAL_TEMPERATURE_K));
    for (hot, cold) in doubled
        .output_density
        .iter()
        .zip(nominal.output_density.iter())
    {
        close(*hot, 2.0 * cold, 1e-12, "thermal density ratio");
    }
    close(
        doubled.integrated_output_variance,
        2.0 * nominal.integrated_output_variance,
        1e-12,
        "integrated thermal variance ratio",
    );
}

#[test]
fn invalid_circuit_temperatures_are_rejected() {
    let mut circuit = Circuit::new();
    assert_eq!(circuit.temperature_k(), None);
    for invalid in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        let error = circuit.set_temperature_k(Some(invalid)).unwrap_err();
        assert!(
            error.0.contains("temperature"),
            "invalid {invalid}: {}",
            error.0
        );
        assert_eq!(
            circuit.temperature_k(),
            None,
            "rejection must store nothing"
        );
    }
    circuit.set_temperature_k(Some(HOT_K)).unwrap();
    assert_eq!(circuit.temperature_k(), Some(HOT_K));
    circuit.set_temperature_k(None).unwrap();
    assert_eq!(circuit.temperature_k(), None);
}

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-temperature-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// V1 drives `in`; R1/R2 divide it onto `out` (pure resistors: a
/// temperature corner cannot change the voltages, only the run id).
fn divider_project() -> PathBuf {
    let root = unique_temp();
    let schematic = Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "1k").unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &schematic).unwrap();
    root
}

#[test]
fn request_temperature_changes_the_run_id_but_absent_is_stable() {
    let root = divider_project();
    let absent = SimulationRequest::op("divider");
    let first = run_simulation(&root, &absent).unwrap();
    let again = run_simulation(&root, &absent).unwrap();
    assert_eq!(first.run_id(), again.run_id());

    let corner = run_simulation(&root, &absent.clone().with_temperature_k(Some(HOT_K))).unwrap();
    assert_ne!(
        corner.run_id(),
        first.run_id(),
        "a temperature corner must not collide with the nominal run"
    );
    // Resistors define no temperature dependence: the corner voltages are
    // the nominal voltages.
    assert_eq!(corner.node_voltages(), first.node_voltages());
}

#[test]
fn invalid_request_temperature_is_a_request_error_before_any_load() {
    let root = unique_temp();
    let request = SimulationRequest::op("divider").with_temperature_k(Some(-1.0));
    let error = run_simulation(&root, &request).unwrap_err();
    assert_eq!(error.kind(), icstudio_spice::SimulationErrorKind::Request);
    assert!(
        error.message().contains("temperature"),
        "{}",
        error.message()
    );
}
