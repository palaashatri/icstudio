//! n-aware PSS-trajectory work-cap gates (see `src/pac.rs`,
//! "Cost/caps"): `work = (n + 2) * steps_per_period <= 200_000` for
//! PSS-trajectory acquisition in `pac_trajectory_data`, checked
//! BEFORE any shooting on the driven-PSS and autonomous-PSS
//! branches; the Hb branch is unaffected. Every gate prints its
//! work arithmetic; refusals are asserted on the error
//! kind/message only (the refusal is pre-acquisition, so no
//! shooting run is paid for).

use std::time::Instant;

use icstudio_spice::{
    AccuracyMode, Circuit, DiodeModel, PacOptions, PacTrajectory, PxfOptions, Waveform,
};

const PERIOD: f64 = 1.0e-3;
const F_IN: f64 = 1_125.0;

/// Star ladder with `non_ground_nodes` non-ground nodes plus the
/// `VLO` voltage branch, i.e. `n = non_ground_nodes + 1` circuit
/// unknowns, plus a distinct zero-DC current probe `IPROBE` at the
/// input node (a current source adds no branch unknown). The
/// refusal this fixture is built for happens before any shooting,
/// so the network only has to pass option/probe validation.
fn star_ladder(non_ground_nodes: usize) -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "VLO",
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
    for i in 0..non_ground_nodes - 1 {
        let node = circuit.node(&format!("n{i}"));
        circuit.resistor(&format!("R{i}"), node, ground, 1_000.0);
    }
    circuit.current_source("IPROBE", input, ground, 0.0);
    circuit
}

fn pac_options(harmonics: usize) -> PacOptions {
    PacOptions {
        period: PERIOD,
        harmonics,
        input_source: "IPROBE".to_string(),
        input_frequencies: vec![F_IN],
    }
}

/// Biased diode detector (the `tests/pac_pss_trajectory.rs` S2/S6
/// sine shape): `n = 3` unknowns (nodes `in`/`out` + the `V1`
/// branch). Warmup-converged on this fixture (shooting = 0, as
/// measured by the S6 gates), so the admitted-boundary run below
/// pays warmup sweeps only, not a shooting Jacobian.
fn diode_detector() -> Circuit {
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
    circuit.current_source("IPROBE", output, ground, 0.0);
    circuit
}

/// Gate 1: `n = 42` ladder at `steps = 20000` has work
/// `(42 + 2) * 20000 = 880_000 > 200_000` and is refused by name
/// before any shooting (FD-cost probe: 54 s release measured,
/// approx. 0.6 ks debug extrapolated). The same ladder through PXF
/// shares `pac_trajectory_data` and is refused identically.
#[test]
fn trajectory_work_cap_refuses_n42_steps20000_before_shooting() {
    // 41 non-ground nodes + 1 voltage branch = 42 unknowns.
    let circuit = star_ladder(41);
    let n = 42usize;
    let steps = 20_000usize;
    let work = (n + 2) * steps;
    println!(
        "gate1 arithmetic: work = ({n} + 2) * {steps} = {work} (cap 200000); \
         probe: n=42/20000 refused, 54s release measured, approx. 0.6ks debug extrapolated"
    );
    assert_eq!(work, 880_000);
    let started = Instant::now();
    let error = circuit
        .periodic_ac_with_trajectory(
            &pac_options(5),
            PacTrajectory::Pss {
                steps_per_period: steps,
            },
            AccuracyMode::Moderate,
        )
        .expect_err("work 880000 must be refused before shooting");
    let elapsed = started.elapsed().as_secs_f64();
    println!("gate1 PAC refusal in {elapsed:e}s (no acquisition attempted): {error}");
    assert!(error.0.contains("PAC PSS trajectory"), "{}", error.0);
    assert!(error.0.contains("work estimate 880000"), "{}", error.0);
    assert!(error.0.contains("n = 42 circuit unknowns"), "{}", error.0);
    assert!(error.0.contains("steps_per_period = 20000"), "{}", error.0);
    assert!(error.0.contains("cap 200000"), "{}", error.0);

    // PXF shares the acquisition helper: same ladder, same refusal.
    let pxf_options = PxfOptions {
        period: PERIOD,
        harmonics: 5,
        input_sources: vec!["IPROBE".to_string()],
        input_frequencies: vec![F_IN],
    };
    let error = circuit
        .periodic_pxf_with_trajectory(
            &pxf_options,
            PacTrajectory::Pss {
                steps_per_period: steps,
            },
            AccuracyMode::Moderate,
        )
        .expect_err("PXF work 880000 must be refused before shooting");
    println!("gate1 PXF refusal (shared acquisition): {error}");
    assert!(error.0.contains("work estimate 880000"), "{}", error.0);
}

/// Gate 2: admitted boundary shape through the public API —
/// `n = 3` diode detector at `steps = 20000` has work
/// `(3 + 2) * 20000 = 100_000 <= 200_000` and runs (warmup-converged
/// fixture, shooting = 0 precedent, so the wall stays small; the
/// actual shooting count and wall are printed).
#[test]
fn trajectory_work_cap_admits_n3_steps20000() {
    let circuit = diode_detector();
    let n = 3usize;
    let steps = 20_000usize;
    let work = (n + 2) * steps;
    println!("gate2 arithmetic: work = ({n} + 2) * {steps} = {work} (cap 200000, admitted)");
    assert_eq!(work, 100_000);
    let started = Instant::now();
    let solution = circuit
        .periodic_ac_with_trajectory(
            &pac_options(5),
            PacTrajectory::Pss {
                steps_per_period: steps,
            },
            AccuracyMode::Moderate,
        )
        .expect("work 100000 at n=3 must be admitted and run");
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "gate2 admitted run: t={elapsed:e}s work={work} n={n} steps={steps} \
         samples={} shooting={} pss_evals={} residual={:e} nodes={:?}",
        solution.samples_per_period,
        solution.hb_newton_iterations,
        solution.pss_period_evaluations,
        solution.residual_ratio,
        solution.nodes
    );
    assert_eq!(solution.samples_per_period, steps);
    assert_eq!(
        solution.trajectory,
        PacTrajectory::Pss {
            steps_per_period: steps
        }
    );
    assert!(solution.residual_ratio <= 1.0, "{solution:?}");
    // Ground + the fixture's two non-ground nodes; with the single
    // V1 branch that is the n = 3 the work arithmetic above used.
    assert_eq!(solution.nodes.len(), 3);
}

/// Gate 3: just over the cap — `n = 100` ladder at `steps = 2000`
/// has work `(100 + 2) * 2000 = 204_000 > 200_000` and is refused
/// before shooting (FD-cost probe: 606 s debug measured). `H = 4`
/// keeps the block at the 900 cap (`9 * 100 = 900`) so option
/// validation passes and only the trajectory work cap refuses.
#[test]
fn trajectory_work_cap_refuses_n100_steps2000_at_204000() {
    // 99 non-ground nodes + 1 voltage branch = 100 unknowns.
    let circuit = star_ladder(99);
    let n = 100usize;
    let steps = 2_000usize;
    let work = (n + 2) * steps;
    println!(
        "gate3 arithmetic: work = ({n} + 2) * {steps} = {work} (cap 200000); \
         probe: n=100/2000 refused, 606s debug measured"
    );
    assert_eq!(work, 204_000);
    let started = Instant::now();
    let error = circuit
        .periodic_ac_with_trajectory(
            &pac_options(4),
            PacTrajectory::Pss {
                steps_per_period: steps,
            },
            AccuracyMode::Moderate,
        )
        .expect_err("work 204000 must be refused before shooting");
    let elapsed = started.elapsed().as_secs_f64();
    println!("gate3 refusal in {elapsed:e}s (no acquisition attempted): {error}");
    assert!(error.0.contains("PAC PSS trajectory"), "{}", error.0);
    assert!(error.0.contains("work estimate 204000"), "{}", error.0);
    assert!(error.0.contains("n = 100 circuit unknowns"), "{}", error.0);
    assert!(error.0.contains("steps_per_period = 2000"), "{}", error.0);
    assert!(error.0.contains("cap 200000"), "{}", error.0);
}

/// Gate 4: the Hb branch is unaffected by the trajectory work cap
/// (it has no step count and acquires no shooting trajectory). One
/// quick Hb PAC run on a linear divider, in the `tests/pac.rs` S1
/// shape, still succeeds and reports the Hb trajectory.
#[test]
fn hb_trajectory_unaffected_by_work_cap() {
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
    circuit.resistor("R2", output, ground, 1_000.0);
    circuit.current_source("IPROBE", output, ground, 0.0);
    // n = 3 (nodes in/out + V1 branch); Hb carries no steps, so no
    // trajectory work is charged: the cap arithmetic that would
    // apply to a PSS run at the step cap is printed for contrast.
    let n = 3usize;
    println!(
        "gate4 arithmetic: Hb has no steps_per_period (no trajectory work charged); \
         for contrast PSS at steps=20000 would be work = ({n} + 2) * 20000 = {}",
        (n + 2) * 20_000
    );
    let solution = circuit
        .periodic_ac_with_trajectory(
            &pac_options(2),
            PacTrajectory::Hb,
            AccuracyMode::Conservative,
        )
        .expect("Hb PAC run must be unaffected by the trajectory work cap");
    println!(
        "gate4 Hb run: samples={} residual={:e} hb_newton={} traj={:?} period={:e}",
        solution.samples_per_period,
        solution.residual_ratio,
        solution.hb_newton_iterations,
        solution.trajectory,
        solution.period
    );
    assert_eq!(solution.trajectory, PacTrajectory::Hb);
    assert_eq!(solution.samples_per_period, 3 * (2 * 2 + 1));
    assert_eq!(solution.period, PERIOD);
    assert!(solution.residual_ratio <= 1.0, "{solution:?}");
}

/// Gate 5: the autonomous branch carries the SAME cap (acquisition
/// cost is identical). `n = 42`, `steps = 20000` autonomous is
/// refused before any autonomous shooting, under the autonomous
/// label. The exact 200_000/200_001 boundary for both labels is
/// pinned by the unit gate on the shared helper in `src/pac.rs`
/// (`trajectory_work_refusal_boundary_is_200000_for_both_labels`).
#[test]
fn trajectory_work_cap_refuses_autonomous_n42_steps20000() {
    // 41 non-ground nodes + 1 voltage branch = 42 unknowns.
    let circuit = star_ladder(41);
    let n = 42usize;
    let steps = 20_000usize;
    let work = (n + 2) * steps;
    println!("gate5 arithmetic: work = ({n} + 2) * {steps} = {work} (cap 200000, autonomous)");
    assert_eq!(work, 880_000);
    let started = Instant::now();
    let error = circuit
        .periodic_ac_with_trajectory(
            &pac_options(5),
            PacTrajectory::PssAutonomous {
                steps_per_period: steps,
            },
            AccuracyMode::Moderate,
        )
        .expect_err("autonomous work 880000 must be refused before shooting");
    let elapsed = started.elapsed().as_secs_f64();
    println!("gate5 autonomous refusal in {elapsed:e}s: {error}");
    assert!(
        error.0.contains("PAC autonomous PSS trajectory"),
        "{}",
        error.0
    );
    assert!(error.0.contains("work estimate 880000"), "{}", error.0);
    assert!(error.0.contains("n = 42 circuit unknowns"), "{}", error.0);
    assert!(error.0.contains("steps_per_period = 20000"), "{}", error.0);
    assert!(error.0.contains("cap 200000"), "{}", error.0);
}
