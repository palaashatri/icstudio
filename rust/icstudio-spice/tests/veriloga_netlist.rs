//! Companion-file Verilog-A binding through the netlist binder, its run
//! identity, and the oracle deck temperature line.
//!
//! The structural netlist has no `A` designator: a Verilog-A instance is
//! written in `X` spelling (`X1 in out va_resistor`), and the registry
//! binding in `from_netlist_with_verilog_a` /
//! `run_netlist_simulation_with_supply_and_verilog_a` resolves the last
//! token against the companion modules. Absent a registry entry the
//! historical flatten-first error is byte-identical.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_models::{BOLTZMANN_CONSTANT, DeviceModelPackage, ELECTRON_CHARGE};
use icstudio_netlist::SpiceParser;
use icstudio_spice::oracle::{OracleEngine, available, run_operating_point};
use icstudio_spice::{
    AccuracyMode, Analysis, Circuit, SimulationSummary, SolverKind, VerilogAModule,
    from_netlist_with_model_package, from_netlist_with_verilog_a, parse_verilog_a,
    run_netlist_simulation, run_netlist_simulation_with_supply_and_verilog_a,
};

const RESISTOR_1K: &str = "\
module va_resistor(p, n);
  parameter real r = 1k;
  analog begin
    I(p,n) <+ V(p,n) / r;
  end
endmodule
";

const RESISTOR_2K: &str = "\
module va_resistor(p, n);
  parameter real r = 2k;
  analog begin
    I(p,n) <+ V(p,n) / r;
  end
endmodule
";

const TEMPERATURE_SINK: &str = "\
module temp_sink(p, n);
  analog begin
    I(p,n) <+ $temperature * 0.000001 + $vt * 0.01;
  end
endmodule
";

/// `V1` drives `in`; the Verilog-A resistor and `R2` divide it onto `out`
/// (the analytic divider of `tests/veriloga.rs`).
const VA_DIVIDER: &str = "VA divider\n\
.subckt top in out 0\n\
V1 in 0 10\n\
X1 in out va_resistor\n\
R2 out 0 1k\n\
.ends top\n";

fn registry(name: &str, source: &str) -> BTreeMap<String, VerilogAModule> {
    let mut registry = BTreeMap::new();
    registry.insert(name.to_string(), parse_verilog_a(source).unwrap());
    registry
}

fn close(actual: f64, expected: f64, relative: f64, label: &str) {
    let tolerance = relative * expected.abs().max(1e-12);
    assert!(
        (actual - expected).abs() <= tolerance,
        "{label}: expected {expected}, got {actual}"
    );
}

#[test]
fn x_spelling_binder_matches_the_analytic_va_divider() {
    let netlist = SpiceParser::parse(VA_DIVIDER).unwrap();
    let circuit = from_netlist_with_verilog_a(
        &netlist,
        &DeviceModelPackage::open_demo_level1(),
        &registry("va_resistor", RESISTOR_1K),
    )
    .unwrap();
    let point = circuit.operating_point().unwrap();
    close(
        point.voltage("out").unwrap(),
        5.0,
        1e-8,
        "VA divider output",
    );
    close(point.voltage("in").unwrap(), 10.0, 1e-8, "source");
}

#[test]
fn unknown_module_keeps_the_legacy_flatten_error_byte_identically() {
    let netlist = SpiceParser::parse(VA_DIVIDER).unwrap();
    let models = DeviceModelPackage::open_demo_level1();
    let legacy = from_netlist_with_model_package(&netlist, &models).unwrap_err();
    assert_eq!(
        legacy.0,
        "instance 'X1' is a subcircuit; flatten the netlist before simulation"
    );

    // Empty registry, and a registry that names a different module, both
    // reproduce the legacy error exactly.
    let empty = from_netlist_with_verilog_a(&netlist, &models, &BTreeMap::new()).unwrap_err();
    assert_eq!(empty, legacy);
    let other =
        from_netlist_with_verilog_a(&netlist, &models, &registry("nope", RESISTOR_1K)).unwrap_err();
    assert_eq!(other, legacy);
}

#[test]
fn terminal_count_mismatch_is_a_named_error() {
    // Three nets against the two-terminal `va_resistor` module.
    let text = "VA count\n\
.subckt top in out 0\n\
V1 in 0 10\n\
X1 in out 0 va_resistor\n\
.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let error = from_netlist_with_verilog_a(
        &netlist,
        &DeviceModelPackage::open_demo_level1(),
        &registry("va_resistor", RESISTOR_1K),
    )
    .unwrap_err();
    assert!(error.0.contains("X1"), "{error}");
    assert!(error.0.contains("va_resistor"), "{error}");
    assert!(error.0.contains("3 terminal"), "{error}");
    assert!(error.0.contains("2 terminal"), "{error}");
}

#[test]
fn temperature_sink_through_the_netlist_follows_the_circuit_temperature() {
    let text = "VA temperature sink\n\
.subckt top out 0\n\
I1 out 0 1m\n\
R1 out 0 1k\n\
X1 out 0 temp_sink\n\
.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let mut circuit = from_netlist_with_verilog_a(
        &netlist,
        &DeviceModelPackage::open_demo_level1(),
        &registry("temp_sink", TEMPERATURE_SINK),
    )
    .unwrap();
    circuit.set_temperature_k(Some(350.0)).unwrap();
    let vt = BOLTZMANN_CONSTANT * 350.0 / ELECTRON_CHARGE;
    let sink = 350.0 * 1e-6 + vt * 0.01;
    let expected = 1000.0 * (1e-3 - sink);
    close(
        circuit.operating_point().unwrap().voltage("out").unwrap(),
        expected,
        1e-8,
        "netlist $temperature sink at 350 K",
    );
}

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    std::env::temp_dir().join(format!(
        "icstudio-veriloga-netlist-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ))
}

fn run_with_registry(
    root: &std::path::Path,
    netlist: &icstudio_netlist::Netlist,
    registry: &BTreeMap<String, VerilogAModule>,
) -> Result<SimulationSummary, icstudio_spice::SimulationError> {
    let models = DeviceModelPackage::open_demo_level1();
    run_netlist_simulation_with_supply_and_verilog_a(
        root,
        netlist,
        "va_divider",
        &models,
        &Analysis::Op,
        AccuracyMode::Moderate,
        false,
        SolverKind::Dense,
        false,
        None,
        None,
        0.0,
        registry,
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
fn different_module_source_changes_the_run_id_and_the_result() {
    let root = unique_temp();
    let netlist = SpiceParser::parse(VA_DIVIDER).unwrap();
    let one_k = registry("va_resistor", RESISTOR_1K);
    let two_k = registry("va_resistor", RESISTOR_2K);

    let first = run_with_registry(&root, &netlist, &one_k).unwrap();
    close(
        summary_voltage(&first, "out"),
        5.0,
        1e-8,
        "1 k VA divider midpoint",
    );
    // Deterministic: the same registry reproduces the same run id.
    assert_eq!(
        run_with_registry(&root, &netlist, &one_k).unwrap().run_id(),
        first.run_id()
    );

    let second = run_with_registry(&root, &netlist, &two_k).unwrap();
    close(
        summary_voltage(&second, "out"),
        10.0 * 1000.0 / 3000.0,
        1e-8,
        "2 k VA divider midpoint",
    );
    assert_ne!(
        second.run_id(),
        first.run_id(),
        "different module source must not collide"
    );
}

#[test]
fn empty_registry_keeps_the_legacy_run_id_on_a_plain_netlist() {
    let root = unique_temp();
    let text = "Divider\n\
.subckt top in out 0\n\
VDD in 0 1.8\n\
R1 in out 1k\n\
R2 out 0 1k\n\
.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let models = DeviceModelPackage::open_demo_level1();
    let legacy = run_netlist_simulation(
        &root,
        &netlist,
        "va_divider",
        &models,
        &Analysis::Op,
        AccuracyMode::Moderate,
        false,
    )
    .unwrap();
    let empty = run_with_registry(&root, &netlist, &BTreeMap::new()).unwrap();
    assert_eq!(empty.run_id(), legacy.run_id());
    assert_eq!(empty.to_json(), legacy.to_json());
    close(
        summary_voltage(&empty, "out"),
        0.9,
        1e-8,
        "plain divider midpoint",
    );
}

fn divider() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 10.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.resistor("R2", output, ground, 1000.0);
    circuit
}

/// The deck temperature token after `prefix`, parsed back to a number.
fn deck_temperature(deck: &str, prefix: &str) -> f64 {
    let line = deck
        .lines()
        .find(|line| line.starts_with(prefix))
        .unwrap_or_else(|| panic!("no line starting with '{prefix}' in:\n{deck}"));
    line[prefix.len()..].trim().parse().unwrap()
}

#[test]
fn oracle_deck_carries_one_global_temperature_line_iff_temperature_is_set() {
    let absent = divider();
    let absent_decks: Vec<String> = [OracleEngine::Ngspice, OracleEngine::Xyce]
        .iter()
        .map(|engine| absent.to_spice_deck(*engine, ".op").unwrap())
        .collect();
    for deck in &absent_decks {
        assert!(
            !deck.contains(".temp"),
            "absent temperature, ngspice line:\n{deck}"
        );
        assert!(
            !deck.contains("TEMP="),
            "absent temperature, Xyce line:\n{deck}"
        );
    }

    let mut hot = divider();
    hot.set_temperature_k(Some(350.0)).unwrap();
    // ngspice manual §2.14: `.temp <value>` in degrees Celsius.
    let ngspice = hot.to_spice_deck(OracleEngine::Ngspice, ".op").unwrap();
    close(
        deck_temperature(&ngspice, ".temp "),
        76.85,
        1e-9,
        "ngspice .temp (deg C)",
    );
    assert_eq!(ngspice.matches(".temp ").count(), 1, "{ngspice}");
    // Removing exactly that line reproduces the absent deck byte for byte.
    let stripped: String = ngspice
        .lines()
        .filter(|line| !line.starts_with(".temp "))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(stripped, absent_decks[0]);

    // Xyce Reference Guide `.OPTIONS DEVICE` table: `TEMP`, in degrees
    // Celsius (a `.TEMP` line is not recognised by Xyce).
    let xyce = hot.to_spice_deck(OracleEngine::Xyce, ".op").unwrap();
    close(
        deck_temperature(&xyce, ".OPTIONS DEVICE TEMP="),
        76.85,
        1e-9,
        "Xyce TEMP (deg C)",
    );
    assert!(
        !xyce.contains(".temp"),
        "Xyce must not get a .temp line:\n{xyce}"
    );
    let stripped: String = xyce
        .lines()
        .filter(|line| !line.starts_with(".OPTIONS DEVICE TEMP="))
        .map(|line| format!("{line}\n"))
        .collect();
    assert_eq!(stripped, absent_decks[1]);
}

#[test]
fn oracle_deck_shows_a_caller_supply_mutation_as_the_element_value() {
    let mut circuit = divider();
    circuit.set_named_source_dc("V1", 0.9).unwrap();
    let deck = circuit.to_spice_deck(OracleEngine::Ngspice, ".op").unwrap();
    assert!(
        deck.lines().any(|line| line == "V1 in 0 dc 9e-1"),
        "overridden DC must be the deck element value:\n{deck}"
    );
    assert!(
        !deck.lines().any(|line| line == "V1 in 0 dc 1e1"),
        "the pre-override value must be gone:\n{deck}"
    );
}

#[test]
fn oracle_report_echoes_the_circuit_temperature_when_an_engine_runs() {
    // Skip-guarded like the differential oracle tests: the report only
    // exists once a real engine has run.
    let mut ran = false;
    for engine in [OracleEngine::Ngspice, OracleEngine::Xyce] {
        if !available(engine) {
            println!(
                "skipping {} temperature echo: binary not found",
                engine.name()
            );
            continue;
        }
        ran = true;
        let mut circuit = divider();
        circuit.set_temperature_k(Some(350.0)).unwrap();
        let report = run_operating_point(&circuit, engine).unwrap();
        assert_eq!(report.engine, engine);
        assert_eq!(report.temperature_k, Some(350.0), "{engine:?} report echo");

        let absent = run_operating_point(&divider(), engine).unwrap();
        assert_eq!(absent.temperature_k, None, "{engine:?} absent echo");
    }
    if !ran {
        println!("skipping oracle temperature echo: no engine binary available");
    }
}

#[test]
fn a_registered_module_wins_over_a_subcircuit_of_the_same_name() {
    let netlist = SpiceParser::parse(&format!(
        "{VA_DIVIDER}.subckt va_resistor p n\nR1 p n 3k\n.ends\n"
    ))
    .unwrap();
    let circuit = from_netlist_with_verilog_a(
        &netlist,
        &DeviceModelPackage::open_demo_level1(),
        &registry("va_resistor", RESISTOR_1K),
    )
    .unwrap();
    let point = circuit.operating_point().unwrap();
    close(point.voltage("out").unwrap(), 5.0, 1e-8, "module, not 3k");
}
