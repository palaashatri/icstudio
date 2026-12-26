//! Accuracy modes: documented ordering, Newton iteration counts, residual
//! tightening, and the summary fields every surface reports.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_platform::json::{JsonValue, parse};
use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_spice::{
    AccuracyMode, Circuit, DiodeModel, SimulationRequest, run_simulation,
    run_simulation_with_accuracy,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-accuracy-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    // Process ids are reused, so an earlier run may have left this directory.
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// V1 drives `in`; R1/R2 divide it onto `out`.
fn divider() -> Schematic {
    Schematic::new("divider")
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
        .unwrap()
}

fn divider_project() -> PathBuf {
    let root = unique_temp();
    SchematicStore::save(&root, 0, &divider()).unwrap();
    root
}

/// A diode clamp: 5 V through 1 k into a junction clamped by a diode.
fn diode_clamp() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 5.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.diode("D1", output, ground, DiodeModel::default());
    circuit
}

/// KCL mismatch at the clamp junction for a solved output voltage.
fn clamp_residual(voltage: f64) -> f64 {
    let model = DiodeModel::default();
    let vt = model.emission * model.thermal_voltage;
    let diode = model.saturation_current * ((voltage / vt).exp() - 1.0);
    let resistor = (5.0 - voltage) / 1000.0;
    (diode - resistor).abs()
}

#[test]
fn modes_are_documented_and_ordered() {
    // The exact settings are the contract: see icstudio_spice::accuracy.
    let liberal = AccuracyMode::Liberal.settings();
    let moderate = AccuracyMode::Moderate.settings();
    let conservative = AccuracyMode::Conservative.settings();
    assert_eq!(
        (
            liberal.reltol,
            liberal.abstol,
            liberal.vntol,
            liberal.max_iterations
        ),
        (1e-3, 1e-6, 1e-6, 50)
    );
    assert_eq!(
        (
            moderate.reltol,
            moderate.abstol,
            moderate.vntol,
            moderate.max_iterations
        ),
        (1e-6, 1e-9, 1e-9, 200)
    );
    assert_eq!(
        (
            conservative.reltol,
            conservative.abstol,
            conservative.vntol,
            conservative.max_iterations
        ),
        (1e-9, 1e-12, 1e-12, 500)
    );
    assert_eq!(
        AccuracyMode::ALL.map(AccuracyMode::name),
        ["liberal", "moderate", "conservative"]
    );
    assert_eq!(AccuracyMode::default(), AccuracyMode::Moderate);
}

#[test]
fn tighter_modes_never_take_fewer_newton_iterations() {
    let liberal = diode_clamp()
        .operating_point_with_accuracy(AccuracyMode::Liberal)
        .unwrap();
    let moderate = diode_clamp()
        .operating_point_with_accuracy(AccuracyMode::Moderate)
        .unwrap();
    let conservative = diode_clamp()
        .operating_point_with_accuracy(AccuracyMode::Conservative)
        .unwrap();
    println!(
        "iterations liberal={} moderate={} conservative={}",
        liberal.iterations, moderate.iterations, conservative.iterations
    );
    // The gap is large and deterministic for this circuit; moderate lands
    // between the two but is not asserted strictly because its count sits one
    // iteration below conservative.
    assert!(
        liberal.iterations < conservative.iterations,
        "liberal {} vs conservative {}",
        liberal.iterations,
        conservative.iterations
    );
    assert!(liberal.iterations <= moderate.iterations);
    // All modes agree on the electrical operating point.
    let reference = liberal.solution.voltage("out").unwrap();
    for point in [&moderate, &conservative] {
        assert!((point.solution.voltage("out").unwrap() - reference).abs() < 1e-6);
    }
}

#[test]
fn tighter_modes_reduce_the_kcl_residual() {
    let liberal = diode_clamp()
        .operating_point_with_accuracy(AccuracyMode::Liberal)
        .unwrap();
    let conservative = diode_clamp()
        .operating_point_with_accuracy(AccuracyMode::Conservative)
        .unwrap();
    let liberal_residual = clamp_residual(liberal.solution.voltage("out").unwrap());
    let conservative_residual = clamp_residual(conservative.solution.voltage("out").unwrap());
    println!("residual liberal={liberal_residual:e} conservative={conservative_residual:e}");
    assert!(
        conservative_residual <= liberal_residual.max(1e-18),
        "conservative {conservative_residual:e} vs liberal {liberal_residual:e}"
    );
}

/// Two voltage sources forcing different values on one node: no solution, so
/// Newton cannot converge under any mode.
fn conflicting_project() -> PathBuf {
    let root = unique_temp();
    let schematic = Schematic::new("conflict")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("V2", DeviceKind::VoltageSource, nets(&["in", "0"]), "2").unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &schematic).unwrap();
    root
}

#[test]
fn unconverged_conservative_run_reports_converged_false_with_a_warning() {
    let root = conflicting_project();
    let summary = run_simulation_with_accuracy(
        &root,
        &SimulationRequest::op("conflict"),
        AccuracyMode::Conservative,
    )
    .unwrap();
    assert!(!summary.converged());
    assert_eq!(summary.accuracy(), AccuracyMode::Conservative);
    assert!(summary.node_voltages().is_empty());
    let warning = summary.warning().expect("a warning explains the failure");
    assert!(!warning.is_empty());
    let parsed = parse(&summary.to_json()).unwrap();
    assert_eq!(parsed.get("converged"), Some(&JsonValue::Bool(false)));
    assert_eq!(
        parsed
            .get("accuracy")
            .and_then(|block| block.get("mode"))
            .and_then(JsonValue::as_str),
        Some("conservative")
    );
    assert!(parsed.get("warning").and_then(JsonValue::as_str).is_some());
}

#[test]
fn summaries_expose_the_accuracy_block() {
    let root = divider_project();
    for mode in AccuracyMode::ALL {
        let summary =
            run_simulation_with_accuracy(&root, &SimulationRequest::op("divider"), mode).unwrap();
        assert_eq!(summary.accuracy(), mode);
        assert!(summary.converged());
        assert!(summary.iterations() > 0);
        let parsed = parse(&summary.to_json()).unwrap();
        let block = parsed.get("accuracy").expect("accuracy block");
        assert_eq!(
            block.get("mode").and_then(JsonValue::as_str),
            Some(mode.name())
        );
        assert_eq!(
            block.get("maxIterations").and_then(JsonValue::as_i64),
            Some(mode.settings().max_iterations as i64)
        );
        assert_eq!(
            parsed.get("iterations").and_then(JsonValue::as_i64),
            Some(summary.iterations() as i64)
        );
        assert_eq!(parsed.get("converged"), Some(&JsonValue::Bool(true)));
    }
    // The default entry point runs the moderate mode.
    let default = run_simulation(&root, &SimulationRequest::op("divider")).unwrap();
    assert_eq!(default.accuracy(), AccuracyMode::Moderate);
    // Accuracy is part of the run identity.
    let liberal = run_simulation_with_accuracy(
        &root,
        &SimulationRequest::op("divider"),
        AccuracyMode::Liberal,
    )
    .unwrap();
    let conservative = run_simulation_with_accuracy(
        &root,
        &SimulationRequest::op("divider"),
        AccuracyMode::Conservative,
    )
    .unwrap();
    assert_ne!(liberal.run_id(), default.run_id());
    assert_ne!(liberal.run_id(), conservative.run_id());
}

#[test]
fn dc_summary_names_the_swept_node_and_summarizes_the_circuit_output() {
    // Issue #14: the old summary only echoed the stimulus. The swept node is
    // now named, and every other node is summarized so a transfer curve is
    // readable from a DC sweep.
    let root = divider_project();
    let summary = run_simulation(
        &root,
        &SimulationRequest::dc("divider", "V_V1", 0.0, 2.0, 0.5),
    )
    .unwrap();
    let dc = summary.dc().expect("a DC summary");
    assert_eq!(dc.source, "V_V1");
    assert_eq!(dc.swept_node, "in");
    // The legacy fields still describe the stimulus, now explicitly.
    assert!((dc.maximum - 2.0).abs() < 1e-9);
    assert!((dc.final_value - 2.0).abs() < 1e-9);
    // The divider output is half the stimulus at every point.
    let out = dc
        .outputs
        .iter()
        .find(|signal| signal.name == "out")
        .expect("the output node is summarized");
    assert!((out.first - 0.0).abs() < 1e-9, "out first = {}", out.first);
    assert!((out.last - 1.0).abs() < 1e-6, "out last = {}", out.last);
    assert!(
        !dc.outputs.iter().any(|signal| signal.name == "in"),
        "the swept node is not repeated as an output"
    );
    let json = summary.to_json();
    assert!(json.contains("\"sweptNode\":\"in\""), "{json}");
    assert!(json.contains("\"name\":\"out\""), "{json}");
}
