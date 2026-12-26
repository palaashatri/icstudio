//! Product-surface wiring of the sparse solver and adaptive transient: the
//! shared [`SimulationRequest`] carries both, the run identity separates them,
//! and the bounded summary reports them.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_spice::{
    AccuracyMode, SimulationErrorKind, SimulationRequest, SolverKind,
    adaptive_options_for_accuracy, run_simulation,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-solver-adaptive-{label}-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// The stored CMOS inverter: VDD/VIN sources, a PMOS/NMOS pair, and a 1 pF
/// load on `out`.
fn inverter_project() -> PathBuf {
    let root = unique_temp("inverter");
    let inverter = Schematic::new("inverter")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "0.9")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MP",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vdd", "vdd"]),
                "pmos",
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "MN",
                DeviceKind::Mosfet,
                nets(&["out", "in", "0", "0"]),
                "nmos",
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("CL", DeviceKind::Capacitor, nets(&["out", "0"]), "1p").unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &inverter).unwrap();
    root
}

/// An RC step stored as a schematic: a pulse source (0 until a 1 ms delay,
/// then a 10 us ramp to 1 V; DC-seeded at 0) through 1 k into 1 uF, so
/// tau = 1 ms. The delay matters: a step at t = 0 is already the operating
/// point, and an ideal (zero-rise) edge is a discontinuity no step-size
/// controller can resolve to an LTE tolerance.
fn rc_project() -> PathBuf {
    let root = unique_temp("rc");
    let rc = Schematic::new("rc")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "pulse:0,1,1m,10u,10u,20,40")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("C1", DeviceKind::Capacitor, nets(&["out", "0"]), "1u").unwrap(),
        )
        .unwrap();
    SchematicStore::save(&root, 0, &rc).unwrap();
    root
}

#[test]
fn sparse_op_on_the_stored_inverter_matches_dense_within_1e_9() {
    let root = inverter_project();
    let dense = run_simulation(
        &root,
        &SimulationRequest::op("inverter").with_solver(SolverKind::Dense),
    )
    .unwrap();
    let sparse = run_simulation(
        &root,
        &SimulationRequest::op("inverter").with_solver(SolverKind::Sparse),
    )
    .unwrap();
    assert_eq!(dense.solver(), SolverKind::Dense);
    assert_eq!(sparse.solver(), SolverKind::Sparse);
    // Different configurations do not collide; identical ones keep one id.
    assert_ne!(dense.run_id(), sparse.run_id());
    let sparse_again = run_simulation(
        &root,
        &SimulationRequest::op("inverter").with_solver(SolverKind::Sparse),
    )
    .unwrap();
    assert_eq!(sparse.run_id(), sparse_again.run_id());
    assert_eq!(sparse.to_json(), sparse_again.to_json());
    assert!(
        dense.to_json().contains("\"solver\":\"dense\""),
        "{}",
        dense.to_json()
    );
    assert!(
        sparse.to_json().contains("\"solver\":\"sparse\""),
        "{}",
        sparse.to_json()
    );
    assert_eq!(dense.node_voltages().len(), sparse.node_voltages().len());
    for ((dense_node, dense_voltage), (sparse_node, sparse_voltage)) in
        dense.node_voltages().iter().zip(sparse.node_voltages())
    {
        assert_eq!(dense_node, sparse_node);
        let tolerance = 1e-9 * dense_voltage.abs().max(1.0);
        assert!(
            (dense_voltage - sparse_voltage).abs() <= tolerance,
            "node {dense_node}: dense {dense_voltage}, sparse {sparse_voltage}"
        );
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn adaptive_tolerances_follow_the_accuracy_mode() {
    // Documented mapping: reltol/vntol loosened by 1000 and capped,
    // abstol loosened by 1e5 and clamped to [1e-4, 1e-3] A.
    let stop = 6e-3;
    let step = 1e-5;
    for (mode, reltol, vntol, abstol) in [
        (AccuracyMode::Liberal, 1e-3, 1e-6, 1e-3),
        (AccuracyMode::Moderate, 1e-3, 1e-6, 1e-4),
        (AccuracyMode::Conservative, 1e-6, 1e-9, 1e-4),
    ] {
        let options = adaptive_options_for_accuracy(mode, step, stop);
        let near = |actual: f64, expected: f64| (actual - expected).abs() <= 1e-9 * expected;
        assert!(near(options.reltol, reltol), "{mode}: {}", options.reltol);
        assert!(near(options.vntol, vntol), "{mode}: {}", options.vntol);
        assert!(near(options.abstol, abstol), "{mode}: {}", options.abstol);
        assert_eq!(options.min_step, step * 1e-6, "{mode}");
        assert_eq!(options.max_step, step.min(stop / 50.0), "{mode}");
        assert!(options.max_steps > 0, "{mode}");
    }
    let liberal = adaptive_options_for_accuracy(AccuracyMode::Liberal, step, stop);
    let conservative = adaptive_options_for_accuracy(AccuracyMode::Conservative, step, stop);
    assert!(liberal.reltol > conservative.reltol);
    assert!(liberal.vntol > conservative.vntol);
}

#[test]
fn adaptive_tran_on_the_rc_fixture_counts_steps_and_matches_fixed_final() {
    let root = rc_project();
    // tau = 1 ms, edge at 1 ms: step 10 us, stop 1 ms + 5 tau.
    let fixed = run_simulation(
        &root,
        &SimulationRequest::tran("rc", 1e-5, 6e-3).with_adaptive(false),
    )
    .unwrap();
    let adaptive = run_simulation(&root, &SimulationRequest::tran("rc", 1e-5, 6e-3)).unwrap();
    println!(
        "fixed points={} adaptive={:?}",
        fixed.sweep().unwrap().points,
        adaptive.adaptive()
    );
    assert_ne!(fixed.run_id(), adaptive.run_id());
    assert!(fixed.adaptive().is_none());
    assert!(
        !fixed.to_json().contains("\"adaptive\""),
        "{}",
        fixed.to_json()
    );
    let counters = adaptive.adaptive().expect("adaptive counters");
    assert!(counters.accepted > 0, "accepted {counters:?}");
    assert!(counters.min_step <= counters.max_step);
    assert!(counters.max_step > 0.0);
    let json = adaptive.to_json();
    assert!(json.contains("\"solver\":\"sparse-lu\""), "{json}");
    assert!(json.contains("\"adaptive\":{\"accepted\":"), "{json}");
    assert!(json.contains("\"rejected\":"), "{json}");
    assert!(json.contains("\"minStep\":"), "{json}");
    assert!(json.contains("\"maxStep\":"), "{json}");
    // Final `out` values of the two runs agree well inside BE accuracy at 5 tau.
    let last_out = |summary: &icstudio_spice::SimulationSummary| {
        summary
            .sweep()
            .unwrap()
            .signals
            .iter()
            .find(|signal| signal.name == "out")
            .expect("out signal")
            .last
    };
    let (fixed_last, adaptive_last) = (last_out(&fixed), last_out(&adaptive));
    println!("fixed final out={fixed_last} adaptive final out={adaptive_last}");
    assert!(
        (fixed_last - adaptive_last).abs() < 5e-3,
        "fixed {fixed_last} vs adaptive {adaptive_last}"
    );
    // Exact analytic value at 5 tau is 1 - e^-5 ~= 0.99326.
    assert!((adaptive_last - (1.0 - (-5.0f64).exp())).abs() < 5e-3);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn adaptive_on_a_non_tran_analysis_is_a_request_error() {
    let root = inverter_project();
    for request in [
        SimulationRequest::op("inverter").with_adaptive(true),
        SimulationRequest::dc("inverter", "V_VIN", 0.0, 1.8, 0.9).with_adaptive(true),
        SimulationRequest::ac("inverter", 1e3, 1e9, 5).with_adaptive(true),
        SimulationRequest::noise("inverter", 1e3, 1e9, 5).with_adaptive(true),
    ] {
        let error = run_simulation(&root, &request).unwrap_err();
        assert_eq!(error.kind(), SimulationErrorKind::Request, "{error}");
        assert!(
            error
                .message()
                .contains("adaptive is only supported for tran"),
            "{error}"
        );
    }
    // The same flag on tran is accepted (and sparse+adaptive combines).
    let adaptive_sparse = run_simulation(
        &root,
        &SimulationRequest::tran("inverter", 1e-11, 1e-9)
            .with_solver(SolverKind::Sparse)
            .with_adaptive(true),
    )
    .unwrap();
    assert_eq!(adaptive_sparse.solver(), SolverKind::Sparse);
    assert!(adaptive_sparse.adaptive().is_some());
    let adaptive_dense = run_simulation(
        &root,
        &SimulationRequest::tran("inverter", 1e-11, 1e-9).with_adaptive(true),
    )
    .unwrap();
    assert_ne!(adaptive_sparse.run_id(), adaptive_dense.run_id());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn request_defaults_are_sparse_lu_and_adaptive_for_tran() {
    let op_request = SimulationRequest::op("inverter");
    assert_eq!(op_request.solver, SolverKind::SparseLu);
    assert!(!op_request.adaptive);
    let tran_default = SimulationRequest::tran("inverter", 1e-11, 1e-9);
    assert_eq!(tran_default.solver, SolverKind::SparseLu);
    assert!(tran_default.adaptive);
    let request = tran_default
        .with_solver(SolverKind::Sparse)
        .with_adaptive(false);
    assert_eq!(request.solver, SolverKind::Sparse);
    assert!(!request.adaptive);
}

/// A ring left exactly at its balance point by the operating point must be able
/// to leave it: long steps would damp the growing oscillation away.
#[test]
fn a_kicked_ring_oscillator_leaves_its_balance_point() {
    let netlist = icstudio_netlist::SpiceParser::parse(
        "ring\n\
         .subckt top n3\n\
         VDD vdd 0 1.8\n\
         IKICK 0 n1 0 waveform=pulse:0,50u,0,10p,10p,200p,1\n\
         X1 n3 n1 vdd inv\n\
         X2 n1 n2 vdd inv\n\
         X3 n2 n3 vdd inv\n\
         .ends\n\
         .subckt inv in out vdd\n\
         MP out in vdd vdd pmos w=2u l=180n\n\
         MN out in 0 0 nmos w=1u l=180n\n\
         C1 out 0 100f\n\
         .ends\n",
    )
    .unwrap();
    let circuit = icstudio_spice::from_netlist_with_model_package(
        &netlist,
        &icstudio_models::DeviceModelPackage::open_demo_level1(),
    )
    .unwrap();
    let options = adaptive_options_for_accuracy(AccuracyMode::Moderate, 2e-11, 3e-9);
    let run = circuit.transient_adaptive(2e-11, 3e-9, options).unwrap();
    assert!(run.max_step_used <= 2e-11);
    let late: Vec<f64> = run
        .times
        .iter()
        .zip(&run.traces["n1"])
        .filter(|(time, _)| **time > 1.5e-9)
        .map(|(_, voltage)| *voltage)
        .collect();
    let low = late.iter().copied().fold(f64::INFINITY, f64::min);
    let high = late.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!(low < 0.2 && high > 1.6, "swing {low}..{high}");
}
