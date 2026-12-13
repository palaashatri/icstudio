//! Direct sparse-LU (`SolverKind::SparseLu`) spike gates.
//!
//! 1. Correctness: ladder systems at n = 64/256/1024 against dense LU
//!    (relative error printed and asserted at 1e-12 of scale).
//! 2. Symbolic reuse: one pattern, 50 value-changing refactorizations,
//!    exactly one symbolic build (unit gate lives in `linalg.rs` too).
//! 3. Shooting smoke: PSS trajectories (diode detector, 200 steps; an
//!    n = 42 ladder) under `SparseLu` must match `Dense` trajectories and
//!    shooting iteration counts — the smoothness claim for the period map
//!    `Phi`, whose finite-difference Jacobian the iterative sparse path
//!    perturbs (measured in `src/pac.rs`: it fails its line search at
//!    n >= 42).
//! 4. Benchmark (`#[ignore]`d, release only): wall time of `Dense`, `Sparse`
//!    (iterative) and `SparseLu` on repeated ladder solves at n = 256/1024.
//!    Run with:
//!    `cargo test --release -p icstudio-spice --test sparse_lu -- --ignored --nocapture`
//!
//! The default solver stays `Dense`; nothing here changes it.

use std::time::Instant;

use icstudio_spice::linalg::{
    SolveMethod, SparseLuSolver, SparseMatrix, reset_sparse_lu_on_current_thread, solve_real,
    solve_with_kind, sparse_lu_counts_on_current_thread,
};
use icstudio_spice::{
    AccuracyMode, Circuit, DiodeModel, PssOptions, PssSolution, SolverKind, Waveform,
};

/// MNA ladder of `size` unknowns: `size - 1` tap nodes joined by series
/// conductances, a shunt conductance at every tap, and one ideal-source
/// branch row (the `linalg.rs` ladder fixture pattern, written directly in
/// terms of the matrix size). `conductance` scales every stamped value; the
/// pattern is identical for every scale.
fn ladder_system(size: usize, conductance: f64) -> (SparseMatrix, Vec<f64>) {
    let branch = size - 1;
    let mut matrix = SparseMatrix::zeros(size);
    let mut rhs = vec![0.0; size];
    matrix.add(0, branch, 1.0);
    matrix.add(branch, 0, 1.0);
    rhs[branch] = 1.0;
    for node in 0..branch {
        matrix.add(node, node, conductance);
        if node + 1 < branch {
            matrix.add(node, node + 1, -conductance);
            matrix.add(node + 1, node, -conductance);
            matrix.add(node + 1, node + 1, conductance);
        }
    }
    (matrix, rhs)
}

/// Prints and asserts `max|dense - actual| / max(1, max|dense|) <= tolerance`.
fn assert_solutions_close(dense: &[f64], actual: &[f64], tolerance: f64, label: &str) {
    assert_eq!(dense.len(), actual.len(), "{label}: length");
    let scale = dense
        .iter()
        .fold(0.0_f64, |max, v| max.max(v.abs()))
        .max(1.0);
    let diff = dense
        .iter()
        .zip(actual)
        .fold(0.0_f64, |max, (d, a)| max.max((d - a).abs()));
    let rel = diff / scale;
    println!("{label}: max|dense|={scale:e} maxdiff={diff:e} rel={rel:e} (tol {tolerance:e})");
    assert!(rel <= tolerance, "{label}: rel {rel:e} over {tolerance:e}");
}

/// Prints and asserts the worst per-point relative trace difference
/// `|dense - actual| / max(1, |dense|)` over every node and sample.
fn assert_traces_close(dense: &PssSolution, actual: &PssSolution, tolerance: f64, label: &str) {
    assert_eq!(dense.times, actual.times, "{label}: time axis");
    let mut worst = 0.0_f64;
    let mut worst_where = String::new();
    for (node, dense_values) in &dense.traces {
        let actual_values = actual
            .trace(node)
            .unwrap_or_else(|_| panic!("{label}: node {node} missing in actual"));
        assert_eq!(dense_values.len(), actual_values.len());
        for (step, (d, a)) in dense_values.iter().zip(actual_values).enumerate() {
            let rel = (d - a).abs() / d.abs().max(1.0);
            if rel > worst {
                worst = rel;
                worst_where = format!("{node}[{step}] dense={d} actual={a}");
            }
        }
    }
    println!(
        "{label}: nodes={} samples={} worst_rel={worst:e} at {worst_where} (tol {tolerance:e})",
        dense.traces.len(),
        dense.times.len(),
        tolerance = tolerance
    );
    assert!(
        worst <= tolerance,
        "{label}: worst {worst:e} over {tolerance:e}"
    );
}

#[test]
fn sparse_lu_ladder_correctness_at_64_256_1024() {
    assert_eq!(SolverKind::default(), SolverKind::Dense);
    println!(
        "default solver = {} (sparse-lu name = {})",
        SolverKind::default(),
        SolverKind::SparseLu
    );
    for size in [64_usize, 256, 1024] {
        let (matrix, rhs) = ladder_system(size, 1.0);
        let dense = solve_real(&matrix.to_dense(), &rhs).expect("dense ladder");
        let mut solver = SparseLuSolver::new();
        let started = Instant::now();
        let result = solver.solve(&matrix, &rhs).expect("sparse-lu ladder");
        let sparse_lu_time = started.elapsed();
        assert_eq!(
            result.method,
            SolveMethod::SparseLu,
            "n={size}: primary sparse-LU path must engage"
        );
        assert_eq!(solver.dense_fallbacks(), 0, "n={size}");
        assert_solutions_close(
            &dense,
            &result.solution,
            1e-12,
            &format!("sparse-lu ladder n={size}"),
        );
        let via_kind =
            solve_with_kind(&matrix, &rhs, SolverKind::SparseLu).expect("solve_with_kind ladder");
        assert_solutions_close(
            &dense,
            &via_kind,
            1e-12,
            &format!("solve_with_kind sparse-lu ladder n={size}"),
        );
        println!(
            "n={size}: stored nnz={} (dense {}) first sparse-lu solve {:?}, \
             symbolic_builds={} numeric={} fallbacks={}",
            matrix.nonzeros(),
            size * size,
            sparse_lu_time,
            solver.symbolic_builds(),
            solver.numeric_factorizations(),
            solver.dense_fallbacks()
        );
    }
}

#[test]
fn sparse_lu_symbolic_reuse_across_50_refactorizations() {
    let mut solver = SparseLuSolver::new();
    let mut last: Option<Vec<f64>> = None;
    for iteration in 0..50 {
        let scale = 1.0 + 0.01 * iteration as f64;
        let (matrix, mut rhs) = ladder_system(64, scale);
        rhs[matrix.size() - 1] = 1.0 + 0.001 * iteration as f64;
        // Keep the stamped pattern byte-identical in structure by touching
        // nothing else: ladder_system stamps the same entries per scale.
        let result = solver.solve(&matrix, &rhs).expect("reuse solve");
        assert_eq!(
            result.method,
            SolveMethod::SparseLu,
            "iteration {iteration} must stay on the primary path"
        );
        last = Some(result.solution);
    }
    let (matrix, mut rhs) = ladder_system(64, 1.0 + 0.01 * 49.0);
    rhs[matrix.size() - 1] = 1.0 + 0.001 * 49.0;
    let dense = solve_real(&matrix.to_dense(), &rhs).expect("dense final");
    assert_solutions_close(&dense, &last.expect("50 solves ran"), 1e-12, "reuse final");
    println!(
        "reuse: symbolic_builds={} numeric_factorizations={} dense_fallbacks={}",
        solver.symbolic_builds(),
        solver.numeric_factorizations(),
        solver.dense_fallbacks()
    );
    assert_eq!(solver.symbolic_builds(), 1);
    assert_eq!(solver.numeric_factorizations(), 50);
    assert_eq!(solver.dense_fallbacks(), 0);
}

/// Biased diode detector (the `tests/pac.rs` shape): 1 V-biased 0.3 V sine
/// at 1 kHz through 1 k into a diode + 1 k load, 0.1 uF at the output.
fn diode_detector(solver: SolverKind) -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "V1",
        input,
        ground,
        Waveform::Sine {
            offset: 1.0,
            amplitude: 0.3,
            frequency: 1.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("R1", input, output, 1_000.0);
    circuit.diode("D1", output, ground, DiodeModel::default());
    circuit.resistor("R2", output, ground, 1_000.0);
    circuit.capacitor("C1", output, ground, 1.0e-7);
    circuit.with_solver(solver)
}

fn pss_options(period: f64, steps: usize) -> PssOptions {
    PssOptions {
        period,
        time_step: period / steps as f64,
        // No Picard warmup: force the finite-difference shooting Newton, the
        // path whose smoothness is under test.
        warmup_periods: 0,
        ..PssOptions::default()
    }
}

fn print_pss(label: &str, solution: &PssSolution) {
    println!(
        "{label}: shooting={} period_evaluations={} newton={} residual_ratio={:e}",
        solution.shooting_iterations,
        solution.period_evaluations,
        solution.newton_iterations,
        solution.residual_ratio
    );
}

#[test]
fn sparse_lu_pss_diode_detector_matches_dense_shooting() {
    // Conservative: the shooting acceptance tolerance (reltol 1e-9) is what
    // bounds how far two converged trajectories can differ; Moderate's
    // 1e-6 acceptance ball could hide a real 1e-9 gate failure.
    let options = pss_options(1e-3, 200);
    let dense = diode_detector(SolverKind::Dense)
        .periodic_steady_state(&options, AccuracyMode::Conservative)
        .expect("dense diode PSS");
    print_pss("diode PSS dense", &dense);
    assert!(dense.residual_ratio <= 1.0, "{dense:?}");
    assert!(
        dense.shooting_iterations >= 1,
        "warmup=0 must exercise shooting Newton, got {dense:?}"
    );

    reset_sparse_lu_on_current_thread();
    let sparse_lu = diode_detector(SolverKind::SparseLu)
        .periodic_steady_state(&options, AccuracyMode::Conservative)
        .expect("sparse-lu diode PSS");
    let counts = sparse_lu_counts_on_current_thread();
    print_pss("diode PSS sparse-lu", &sparse_lu);
    println!(
        "diode PSS sparse-lu thread counts: symbolic_builds={} numeric_factorizations={} \
         dense_fallbacks={}",
        counts.symbolic_builds, counts.numeric_factorizations, counts.dense_fallbacks
    );
    assert!(sparse_lu.residual_ratio <= 1.0, "{sparse_lu:?}");
    assert_eq!(
        sparse_lu.shooting_iterations, dense.shooting_iterations,
        "shooting iteration counts must match (smooth Phi)"
    );
    assert_eq!(
        sparse_lu.period_evaluations, dense.period_evaluations,
        "period evaluation counts must match"
    );
    assert_eq!(
        sparse_lu.newton_iterations, dense.newton_iterations,
        "inner Newton iteration counts must match"
    );
    assert_traces_close(&dense, &sparse_lu, 1e-9, "diode PSS sparse-lu vs dense");
    assert_eq!(counts.dense_fallbacks, 0, "{counts:?}");
    assert!(
        counts.numeric_factorizations > 0,
        "sparse-LU primary path never engaged: {counts:?}"
    );
    assert!(counts.symbolic_builds >= 1, "{counts:?}");
}

/// RC ladder with exactly 42 circuit unknowns: the sine source node plus 40
/// tap nodes (41 non-ground nodes) and the source branch (1) = 42. Series
/// 1 k resistors between taps, 1 nF shunt capacitor per tap.
fn ladder42_circuit(solver: SolverKind) -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "V1",
        input,
        ground,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 1.0,
            frequency: 1.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    let mut previous = input;
    for index in 0..40 {
        let tap = circuit.node(&format!("t{index}"));
        circuit.resistor(&format!("R{index}"), previous, tap, 1_000.0);
        circuit.capacitor(&format!("C{index}"), tap, ground, 1.0e-9);
        previous = tap;
    }
    circuit.with_solver(solver)
}

#[test]
fn sparse_lu_pss_ladder42_matches_dense_and_iterative_outcome_is_reported() {
    // n = 42 unknowns; 100 steps/period keep a debug run bounded while the
    // finite-difference Jacobian (44 period evaluations per shooting
    // iteration) is fully exercised. `src/pac.rs` records that the
    // iterative sparse solver fails its line search at n >= 42 on its
    // 2000-step fixture; here the iterative outcome is printed, not assumed.
    let options = pss_options(1e-3, 100);
    let dense_circuit = ladder42_circuit(SolverKind::Dense);
    // 42 named nodes including ground -> 41 voltage unknowns + 1 branch.
    assert_eq!(dense_circuit.node_names().len(), 42);
    let dense = dense_circuit
        .periodic_steady_state(&options, AccuracyMode::Conservative)
        .expect("dense ladder42 PSS");
    print_pss("ladder42 PSS dense", &dense);
    assert!(dense.residual_ratio <= 1.0, "{dense:?}");
    assert!(
        dense.shooting_iterations >= 1,
        "warmup=0 must exercise shooting Newton, got {dense:?}"
    );

    reset_sparse_lu_on_current_thread();
    let sparse_lu = ladder42_circuit(SolverKind::SparseLu)
        .periodic_steady_state(&options, AccuracyMode::Conservative)
        .expect("sparse-lu ladder42 PSS");
    let counts = sparse_lu_counts_on_current_thread();
    print_pss("ladder42 PSS sparse-lu", &sparse_lu);
    println!(
        "ladder42 PSS sparse-lu thread counts: symbolic_builds={} \
         numeric_factorizations={} dense_fallbacks={}",
        counts.symbolic_builds, counts.numeric_factorizations, counts.dense_fallbacks
    );
    assert!(sparse_lu.residual_ratio <= 1.0, "{sparse_lu:?}");
    assert_eq!(
        sparse_lu.shooting_iterations, dense.shooting_iterations,
        "shooting iteration counts must match (smooth Phi)"
    );
    assert_eq!(sparse_lu.period_evaluations, dense.period_evaluations);
    assert_eq!(sparse_lu.newton_iterations, dense.newton_iterations);
    assert_traces_close(&dense, &sparse_lu, 1e-9, "ladder42 PSS sparse-lu vs dense");
    assert_eq!(counts.dense_fallbacks, 0, "{counts:?}");
    assert!(counts.numeric_factorizations > 0, "{counts:?}");

    match ladder42_circuit(SolverKind::Sparse)
        .periodic_steady_state(&options, AccuracyMode::Conservative)
    {
        Ok(iterative) => {
            print_pss("ladder42 PSS sparse-iterative", &iterative);
            println!(
                "ladder42 PSS sparse-iterative converged at steps=100 \
                 (shooting={} vs dense {}); the pac.rs line-search failure \
                 was measured at steps=2000",
                iterative.shooting_iterations, dense.shooting_iterations
            );
            assert_traces_close(
                &dense,
                &iterative,
                1e-6,
                "ladder42 PSS sparse-iterative vs dense",
            );
        }
        Err(error) => {
            println!("ladder42 PSS sparse-iterative FAILED (as pac.rs measured at n>=42): {error}");
        }
    }
}

/// Release-only wall-clock comparison on repeated ladder solves with
/// changing values on one pattern (a Newton-loop-shaped workload).
#[test]
#[ignore = "benchmark: run in release with --ignored --nocapture"]
fn sparse_lu_benchmark_ladder_release() {
    for size in [256_usize, 1024] {
        let reps = if size == 256 { 20 } else { 10 };
        let systems: Vec<(SparseMatrix, Vec<f64>)> = (0..reps)
            .map(|rep| {
                let (matrix, mut rhs) = ladder_system(size, 1.0 + 0.001 * rep as f64);
                rhs[size - 1] = 1.0 + 0.01 * rep as f64;
                (matrix, rhs)
            })
            .collect();
        let (first_matrix, first_rhs) = &systems[0];
        let dense_first = solve_real(&first_matrix.to_dense(), first_rhs).expect("dense ref");
        println!(
            "benchmark n={size}: reps={reps} nnz={}",
            first_matrix.nonzeros()
        );
        let mut walls: Vec<(SolverKind, f64, f64)> = Vec::new();
        for kind in [SolverKind::Dense, SolverKind::Sparse, SolverKind::SparseLu] {
            if kind == SolverKind::SparseLu {
                reset_sparse_lu_on_current_thread();
            }
            let mut times: Vec<f64> = Vec::with_capacity(reps);
            let mut checksum = 0.0_f64;
            for (matrix, rhs) in &systems {
                let started = Instant::now();
                let solution =
                    solve_with_kind(matrix, rhs, kind).expect("benchmark solve must converge");
                times.push(started.elapsed().as_secs_f64());
                checksum += std::hint::black_box(solution.iter().sum::<f64>());
            }
            times.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let total: f64 = times.iter().sum();
            let median = times[times.len() / 2];
            walls.push((kind, total, median));
            println!(
                "  n={size} {kind}: total={total:.6}s median={median:.6}s \
                 min={:.6}s checksum={checksum:e}",
                times[0]
            );
            if kind == SolverKind::SparseLu {
                let counts = sparse_lu_counts_on_current_thread();
                println!(
                    "  n={size} sparse-lu thread counts: symbolic_builds={} \
                     numeric_factorizations={} dense_fallbacks={}",
                    counts.symbolic_builds, counts.numeric_factorizations, counts.dense_fallbacks
                );
                assert_eq!(counts.symbolic_builds, 1, "{counts:?}");
                assert_eq!(counts.dense_fallbacks, 0, "{counts:?}");
            }
        }
        let dense_total = walls[0].1;
        let sparse_total = walls[1].1;
        let lu_total = walls[2].1;
        println!(
            "benchmark n={size} summary: dense={dense_total:.6}s sparse-iterative={sparse_total:.6}s \
             sparse-lu={lu_total:.6}s ratios sparse-lu/dense={:.3} sparse-iterative/dense={:.3}",
            lu_total / dense_total,
            sparse_total / dense_total
        );
        // Correctness spot-check of the primary path at this size (the timed
        // path itself is validated in the correctness gate above).
        let mut solver = SparseLuSolver::new();
        let result = solver
            .solve(first_matrix, first_rhs)
            .expect("sparse-lu ref");
        assert_eq!(result.method, SolveMethod::SparseLu);
        assert_solutions_close(&dense_first, &result.solution, 1e-9, "benchmark sparse-lu");
        println!(
            "benchmark conclusion n={size}: default stays Dense in this slice; \
             sparse-lu total/dense = {:.3} (integrator decides any default change)",
            lu_total / dense_total
        );
    }
}
