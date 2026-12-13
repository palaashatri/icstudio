//! Dense-versus-sparse solver agreement and scaling evidence.
//!
//! Every circuit here is solved twice -- once with the default dense LU and
//! once with the sparse BiCGStab/ILU(0) path -- and the results must agree
//! within 1e-9 relative (1e-9 absolute below 1 V, where a relative bound has no
//! meaning). The scaling test at the bottom is `#[ignore]`d because it is slow
//! in a debug build; run it with
//! `cargo test -p icstudio-spice --test sparse -- --ignored --nocapture`.

use std::time::Instant;

use icstudio_spice::linalg::{
    IterativeOptions, SolveMethod, SparseMatrix, solve_real, solve_sparse_with_options,
};
use icstudio_spice::{Circuit, MosfetModel, Solution, SolverKind, TransientSolution};

fn solve_both(circuit: &Circuit) -> (Solution, Solution) {
    let dense = circuit
        .clone()
        .with_solver(SolverKind::Dense)
        .operating_point()
        .expect("dense operating point");
    let sparse = circuit
        .clone()
        .with_solver(SolverKind::Sparse)
        .operating_point()
        .expect("sparse operating point");
    (dense, sparse)
}

/// Node voltages agree within 1e-9 relative (1e-9 absolute below 1 V).
fn assert_voltages_match(dense: &Solution, sparse: &Solution, label: &str) {
    assert_eq!(
        dense.node_voltages().len(),
        sparse.node_voltages().len(),
        "{label}: node count"
    );
    for (index, (dense_value, sparse_value)) in dense
        .node_voltages()
        .iter()
        .zip(sparse.node_voltages())
        .enumerate()
    {
        let tolerance = 1e-9 * dense_value.abs().max(1.0);
        assert!(
            (dense_value - sparse_value).abs() <= tolerance,
            "{label}: node {index}: dense {dense_value}, sparse {sparse_value}"
        );
    }
}

/// Traces agree within 1e-9 relative at every time point.
fn assert_traces_match(dense: &TransientSolution, sparse: &TransientSolution, label: &str) {
    assert_eq!(dense.times, sparse.times, "{label}: time axis");
    for (node, dense_values) in &dense.traces {
        let sparse_values = sparse
            .traces
            .get(node)
            .expect("both solvers trace every node");
        assert_eq!(
            dense_values.len(),
            sparse_values.len(),
            "{label}: {node} length"
        );
        for (step, (dense_value, sparse_value)) in
            dense_values.iter().zip(sparse_values).enumerate()
        {
            let tolerance = 1e-9 * dense_value.abs().max(1.0);
            assert!(
                (dense_value - sparse_value).abs() <= tolerance,
                "{label}: node {node} step {step}: dense {dense_value}, sparse {sparse_value}"
            );
        }
    }
}

/// A resistive ladder of `segments` series resistors with increasing values,
/// driven by an ideal source and terminated in a load.
fn resistive_ladder(segments: usize) -> Circuit {
    let mut circuit = Circuit::new();
    let ground = circuit.ground();
    let input = circuit.node("in");
    circuit.voltage_source("VIN", input, ground, 1.0);
    let mut previous = input;
    for index in 0..segments {
        let node = circuit.node(&format!("n{index}"));
        circuit.resistor(
            &format!("R{index}"),
            previous,
            node,
            1e3 * (index as f64 + 1.0),
        );
        previous = node;
    }
    circuit.resistor("RLOAD", previous, ground, 2e3);
    circuit
}

#[test]
fn resistive_ladder_matches_dense() {
    let (dense, sparse) = solve_both(&resistive_ladder(40));
    assert_voltages_match(&dense, &sparse, "resistive ladder");
}

/// An RC low-pass driven by a 1 ns pulse: every backward-Euler step is a new
/// MNA system with capacitor companion models.
fn rc_step() -> Circuit {
    let mut circuit = Circuit::new();
    let ground = circuit.ground();
    let input = circuit.node("in");
    let output = circuit.node("out");
    circuit.voltage_pulse("VIN", input, ground, 0.0, 1.0, 0.0, 1e-12, 1e-9, 0.0);
    circuit.resistor("R", input, output, 1e3);
    circuit.capacitor("C", output, ground, 1e-15);
    circuit
}

#[test]
fn rc_transient_step_matches_dense() {
    let circuit = rc_step();
    let dense = circuit
        .clone()
        .with_solver(SolverKind::Dense)
        .transient(1e-12, 1e-11)
        .expect("dense transient");
    let sparse = circuit
        .clone()
        .with_solver(SolverKind::Sparse)
        .transient(1e-12, 1e-11)
        .expect("sparse transient");
    assert_traces_match(&dense, &sparse, "RC step");
}

/// A CMOS inverter with a 1.8 V supply and a swept input.
fn inverter() -> Circuit {
    let mut circuit = Circuit::new();
    let ground = circuit.ground();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.voltage_source("VIN", input, ground, 0.9);
    circuit.mosfet(
        "MP",
        output,
        input,
        vdd,
        vdd,
        2.0,
        1.0,
        MosfetModel::pmos(0.4, 2e-3),
    );
    circuit.mosfet(
        "MN",
        output,
        input,
        ground,
        ground,
        1.0,
        1.0,
        MosfetModel::nmos(0.4, 1e-3),
    );
    circuit
}

#[test]
fn inverter_dc_sweep_matches_dense() {
    let circuit = inverter();
    let dense = circuit
        .clone()
        .with_solver(SolverKind::Dense)
        .dc_sweep("VIN", 0.0, 1.8, 0.05)
        .expect("dense sweep");
    let sparse = circuit
        .clone()
        .with_solver(SolverKind::Sparse)
        .dc_sweep("VIN", 0.0, 1.8, 0.05)
        .expect("sparse sweep");
    assert_eq!(dense.len(), sparse.len(), "sweep point count");
    for ((dense_value, dense_solution), (sparse_value, sparse_solution)) in
        dense.iter().zip(&sparse)
    {
        assert_eq!(dense_value, sparse_value, "sweep value");
        assert_voltages_match(
            dense_solution,
            sparse_solution,
            &format!("inverter at {dense_value} V"),
        );
    }
}

/// The 72-node resistor chain from the MCP summary-bounding test: the input
/// node, 70 intermediate nodes, ground, and 71 series resistors.
#[test]
fn seventy_two_node_chain_matches_dense() {
    let mut circuit = Circuit::new();
    let ground = circuit.ground();
    let input = circuit.node("in");
    circuit.voltage_source("V1", input, ground, 1.0);
    let mut previous = input;
    for index in 0..70 {
        let next = circuit.node(&format!("n{index}"));
        circuit.resistor(&format!("R{index}"), previous, next, 1e3);
        previous = next;
    }
    circuit.resistor("R70", previous, ground, 1e3);
    assert_eq!(circuit.node_names().len(), 72);
    let (dense, sparse) = solve_both(&circuit);
    assert_voltages_match(&dense, &sparse, "72-node chain");
}

/// MNA system of a long RC ladder at one transient step: `segments` series
/// conductances of 1 mS, a 1 mS capacitor-companion shunt at every tap, and
/// one ideal 1 V source. Well conditioned, and structurally sparse.
fn rc_ladder_system(segments: usize) -> (SparseMatrix, Vec<f64>) {
    let unknown_nodes = segments + 1;
    let size = unknown_nodes + 1;
    let branch = unknown_nodes;
    let mut matrix = SparseMatrix::zeros(size);
    let mut rhs = vec![0.0; size];
    matrix.add(0, branch, 1.0);
    matrix.add(branch, 0, 1.0);
    rhs[branch] = 1.0;
    let series = 1e-3;
    let shunt = 1e-3;
    matrix.add(0, 0, shunt);
    for index in 0..segments {
        let a = 1 + index;
        let b = 2 + index;
        matrix.add(a - 1, a - 1, series);
        matrix.add(b - 1, b - 1, series);
        matrix.add(a - 1, b - 1, -series);
        matrix.add(b - 1, a - 1, -series);
        matrix.add(b - 1, b - 1, shunt);
    }
    (matrix, rhs)
}

#[test]
#[ignore = "scaling evidence (slow in a debug build): run with --ignored --nocapture"]
fn long_rc_ladder_scaling() {
    let segments = 1000;
    let (matrix, rhs) = rc_ladder_system(segments);
    let size = matrix.size();
    let dense = matrix.to_dense();

    let start = Instant::now();
    let dense_solution = solve_real(&dense, &rhs).expect("dense solve");
    let dense_time = start.elapsed();

    let start = Instant::now();
    let sparse = solve_sparse_with_options(&matrix, &rhs, &IterativeOptions::default())
        .expect("sparse solve");
    let sparse_time = start.elapsed();

    assert_eq!(
        sparse.method,
        SolveMethod::Bicgstab,
        "the sparse path must converge iteratively here, not fall back"
    );
    for (index, (dense_value, sparse_value)) in
        dense_solution.iter().zip(&sparse.solution).enumerate()
    {
        let tolerance = 1e-9 * dense_value.abs().max(1.0);
        assert!(
            (dense_value - sparse_value).abs() <= tolerance,
            "unknown {index}: dense {dense_value}, sparse {sparse_value}"
        );
    }
    println!(
        "RC ladder MNA ({} unknowns): dense stores {} entries and solved in {:?}; \
         sparse stores {} entries and solved in {:?} with {} BiCGStab iterations",
        size,
        size * size,
        dense_time,
        matrix.nonzeros(),
        sparse_time,
        sparse.iterations,
    );
    assert!(
        matrix.nonzeros() < size * size,
        "sparse must store fewer entries than dense"
    );
    assert!(
        sparse_time < dense_time,
        "sparse must be faster than dense at this size"
    );
}
