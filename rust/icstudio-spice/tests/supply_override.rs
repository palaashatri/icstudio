//! Named-supply-source DC override: a corners run may override the DC
//! value of one named voltage source, applied after binding. Absent is
//! the legacy run byte for byte; present folds into the run identity
//! (including an explicit 0.0); unknown names, non-voltage-source names,
//! waveform sources, and non-finite volts are named refusals.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_models::DeviceModelPackage;
use icstudio_netlist::SpiceParser;
use icstudio_spice::{
    AccuracyMode, Analysis, Circuit, Complex, Element, SimulationErrorKind, SimulationSummary,
    SolverKind, Waveform, run_netlist_simulation, run_netlist_simulation_with_supply,
};

/// Analytic expectations are exact for this circuit (equal resistors);
/// the tolerance only covers the linear solver's rounding.
fn close(actual: f64, expected: f64, label: &str) {
    assert!(
        (actual - expected).abs() < 1e-9,
        "{label}: expected {expected}, got {actual}"
    );
}

/// `VDD` (1.8 V nominal) through equal-value R1/R2: `out` is half the
/// source voltage, analytically.
fn divider() -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let out = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.resistor("R1", vdd, out, 1000.0);
    circuit.resistor("R2", out, ground, 1000.0);
    circuit
}

fn source_dc(circuit: &Circuit, name: &str) -> f64 {
    for element in circuit.elements() {
        if let Element::VoltageSource { name: n, dc, .. } = element
            && n == name
        {
            return *dc;
        }
    }
    panic!("no voltage source named '{name}'");
}

fn out_voltage(circuit: &Circuit) -> f64 {
    circuit.operating_point().unwrap().voltage("out").unwrap()
}

#[test]
fn named_override_moves_the_divider_node_analytically() {
    close(
        out_voltage(&divider()),
        0.9,
        "absent override keeps netlist DC",
    );

    let mut halved = divider();
    halved.set_named_source_dc("VDD", 0.9).unwrap();
    assert_eq!(source_dc(&halved, "VDD"), 0.9);
    close(
        out_voltage(&halved),
        0.45,
        "0.9 V source over equal resistors",
    );

    let mut zeroed = divider();
    zeroed.set_named_source_dc("VDD", 0.0).unwrap();
    close(out_voltage(&zeroed), 0.0, "explicit 0.0 is a real 0 V rail");

    let mut negative = divider();
    negative.set_named_source_dc("VDD", -1.8).unwrap();
    close(out_voltage(&negative), -0.9, "negative rail legal");
}

#[test]
fn unknown_non_source_and_non_finite_overrides_are_named_and_mutate_nothing() {
    let mut circuit = divider();
    let error = circuit.set_named_source_dc("NOPE", 0.9).unwrap_err();
    assert!(error.message().contains("NOPE"), "{}", error.message());
    assert!(error.message().contains("unknown"), "{}", error.message());
    assert_eq!(source_dc(&circuit, "VDD"), 1.8);

    let error = circuit.set_named_source_dc("R1", 0.9).unwrap_err();
    assert!(error.message().contains("R1"), "{}", error.message());
    assert!(
        error.message().contains("not a voltage source"),
        "{}",
        error.message()
    );
    assert_eq!(source_dc(&circuit, "VDD"), 1.8);

    // A current source is an independent source but not a voltage source:
    // the override still refuses by name.
    let mut with_current = Circuit::new();
    let node = with_current.node("n");
    let ground = with_current.ground();
    with_current.current_source("I1", node, ground, 1e-3);
    let error = with_current.set_named_source_dc("I1", 0.9).unwrap_err();
    assert!(error.message().contains("I1"), "{}", error.message());
    assert!(
        error.message().contains("not a voltage source"),
        "{}",
        error.message()
    );

    for invalid in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let error = circuit.set_named_source_dc("VDD", invalid).unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Request, "{invalid}");
        assert!(
            error.message().contains("VDD") && error.message().contains("finite"),
            "invalid {invalid}: {}",
            error.message()
        );
        assert_eq!(source_dc(&circuit, "VDD"), 1.8, "rejection stores nothing");
    }
}

#[test]
fn waveform_sources_refuse_the_override_by_name() {
    let builders: Vec<(&str, Circuit)> = {
        let mut pulse = Circuit::new();
        let node = pulse.node("n");
        let ground = pulse.ground();
        pulse.voltage_pulse("VP", node, ground, 0.0, 1.8, 0.0, 1e-9, 1e-6, 2e-6);
        pulse.resistor("R1", node, ground, 1000.0);

        let mut sine = Circuit::new();
        let node = sine.node("n");
        let ground = sine.ground();
        sine.voltage_waveform(
            "VP",
            node,
            ground,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1e6,
                delay: 0.0,
                damping: 0.0,
            },
        );
        sine.resistor("R1", node, ground, 1000.0);

        let mut pwl = Circuit::new();
        let node = pwl.node("n");
        let ground = pwl.ground();
        pwl.voltage_waveform(
            "VP",
            node,
            ground,
            Waveform::pwl(vec![(0.0, 0.0), (1e-6, 1.8)]).unwrap(),
        );
        pwl.resistor("R1", node, ground, 1000.0);

        vec![("pulse", pulse), ("sine", sine), ("pwl", pwl)]
    };
    for (kind, mut circuit) in builders {
        let before = source_dc(&circuit, "VP");
        let error = circuit.set_named_source_dc("VP", 0.9).unwrap_err();
        assert!(
            error.message().contains("VP"),
            "{kind}: {}",
            error.message()
        );
        assert!(
            error.message().contains("waveform") && error.message().contains(kind),
            "{kind}: {}",
            error.message()
        );
        assert_eq!(
            source_dc(&circuit, "VP"),
            before,
            "{kind}: refusal mutates nothing"
        );
    }
}

#[test]
fn the_ac_phasor_is_untouched_by_a_dc_override() {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let out = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("VDD", vdd, ground, 1.8, Complex::new(0.5, 0.25));
    circuit.resistor("R1", vdd, out, 1000.0);
    circuit.resistor("R2", out, ground, 1000.0);
    circuit.set_named_source_dc("VDD", 0.9).unwrap();

    close(
        out_voltage(&circuit),
        0.45,
        "operating point follows the DC override",
    );
    let ac = circuit.ac(1e3).unwrap();
    let phasor = ac.voltage("vdd").unwrap();
    close(phasor.re, 0.5, "AC phasor real part untouched");
    close(phasor.im, 0.25, "AC phasor imaginary part untouched");
    let divided = ac.voltage("out").unwrap();
    close(divided.re, 0.25, "divided AC real part");
    close(divided.im, 0.125, "divided AC imaginary part");
}

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-supply-override-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

const DIVIDER_NETLIST: &str = "Divider supply\n\
.subckt top in out 0\n\
VDD in 0 1.8\n\
R1 in out 1k\n\
R2 out 0 1k\n\
.ends top\n";

fn run_supply(
    root: &std::path::Path,
    netlist: &icstudio_netlist::Netlist,
    supply_source: Option<&str>,
    supply_volts: f64,
) -> Result<SimulationSummary, icstudio_spice::SimulationError> {
    let models = DeviceModelPackage::open_demo_level1();
    run_netlist_simulation_with_supply(
        root,
        netlist,
        "divider",
        &models,
        &Analysis::Op,
        AccuracyMode::Moderate,
        false,
        SolverKind::Dense,
        false,
        None,
        supply_source,
        supply_volts,
    )
}

fn summary_voltage(summary: &SimulationSummary, node: &str) -> f64 {
    summary
        .node_voltages()
        .iter()
        .find(|(name, _)| name == node)
        .map(|(_, voltage)| *voltage)
        .unwrap_or_else(|| panic!("node '{node}' not in summary"))
}

#[test]
fn netlist_entry_absent_supply_is_the_legacy_run_and_present_supply_folds() {
    let root = unique_temp();
    let netlist = SpiceParser::parse(DIVIDER_NETLIST).unwrap();
    let models = DeviceModelPackage::open_demo_level1();
    let legacy = run_netlist_simulation(
        &root,
        &netlist,
        "divider",
        &models,
        &Analysis::Op,
        AccuracyMode::Moderate,
        false,
    )
    .unwrap();
    close(
        summary_voltage(&legacy, "out"),
        0.9,
        "legacy divider midpoint",
    );
    close(summary_voltage(&legacy, "in"), 1.8, "legacy rail");

    // Absent pair: byte-identical legacy run id and values, even when a
    // (meaningless) volts value rides along.
    for carried in [0.0, f64::NAN] {
        let absent = run_supply(&root, &netlist, None, carried).unwrap();
        assert_eq!(absent.run_id(), legacy.run_id(), "carried volts {carried}");
        assert_eq!(absent.node_voltages(), legacy.node_voltages());
        assert_eq!(absent.to_json(), legacy.to_json());
    }

    // Present override: wins over the netlist DC of the named source and
    // folds into the identity.
    let halved = run_supply(&root, &netlist, Some("VDD"), 0.9).unwrap();
    close(summary_voltage(&halved, "in"), 0.9, "overridden rail");
    close(summary_voltage(&halved, "out"), 0.45, "overridden midpoint");
    assert_ne!(halved.run_id(), legacy.run_id());

    // Explicit 0.0: a real 0 V rail, with its own identity.
    let zeroed = run_supply(&root, &netlist, Some("VDD"), 0.0).unwrap();
    close(
        summary_voltage(&zeroed, "out"),
        0.0,
        "explicit zero rail midpoint",
    );
    assert_ne!(zeroed.run_id(), legacy.run_id());
    assert_ne!(zeroed.run_id(), halved.run_id());

    let negative = run_supply(&root, &netlist, Some("VDD"), -1.8).unwrap();
    close(
        summary_voltage(&negative, "out"),
        -0.9,
        "negative rail midpoint",
    );

    // Named refusals through the run entry.
    let error = run_supply(&root, &netlist, Some("NOPE"), 0.9).unwrap_err();
    assert!(error.message().contains("NOPE"), "{}", error.message());

    let error = run_supply(&root, &netlist, Some("R1"), 0.9).unwrap_err();
    assert!(error.message().contains("R1"), "{}", error.message());
    assert!(
        error.message().contains("not a voltage source"),
        "{}",
        error.message()
    );

    let error = run_supply(&root, &netlist, Some("VDD"), f64::NAN).unwrap_err();
    assert_eq!(error.kind(), SimulationErrorKind::Request);
    assert!(
        error.message().contains("VDD") && error.message().contains("finite"),
        "{}",
        error.message()
    );
}

#[test]
fn netlist_entry_refuses_a_waveform_supply_source() {
    let root = unique_temp();
    let text = "Pulse supply\n\
.subckt top in out 0\n\
VDD in 0 0 waveform=pulse:0,1.8,0,1n,1u,2u\n\
R1 in out 1k\n\
R2 out 0 1k\n\
.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let error = run_supply(&root, &netlist, Some("VDD"), 0.9).unwrap_err();
    assert!(error.message().contains("VDD"), "{}", error.message());
    assert!(
        error.message().contains("waveform") && error.message().contains("pulse"),
        "{}",
        error.message()
    );
    // Without the override the same netlist still runs (pulse DC at t=0
    // is the initial value, 0).
    let absent = run_supply(&root, &netlist, None, 0.0).unwrap();
    close(
        summary_voltage(&absent, "out"),
        0.0,
        "legacy pulse-source midpoint",
    );
}
