//! Driven shooting PSS: analytic RC-sine and pulse fixtures against closed
//! forms, a nonlinear pulse-driven inverter smoke (the direct-Newton gate),
//! named period-detection rejections, the evaluation budget, and the shared
//! simulate layer (`Analysis::Pss`).
//!
//! Tolerance derivations. Backward Euler is first order: with `N` steps per
//! period the global error is `O(h)` relative to the circuit time constants,
//! and the inner Newton solves add at most the mode tolerance
//! (`vntol + reltol * |v|`, moderate: `1e-9 + 1e-6 * |v|`). The shooting
//! residual itself is certified at that same weighted tolerance
//! (`residual_ratio <= 1`), so endpoint periodicity is at the Newton-noise
//! level, far below the BE discretization error asserted against the
//! analytic solutions. Each test prints its measured worst error and
//! counters so the margins are on record.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicStore};
use icstudio_spice::{
    AccuracyMode, Circuit, MosfetModel, PssOptions, SimulationRequest, Waveform, parse_verilog_a,
    results_root, run_simulation,
};

const TAU: f64 = 1e-3;

/// RC low-pass (R = 1 k, C = 1 uF, tau = 1 ms) driven by a unit sine with
/// `omega * tau = 1`, so the exact steady state is known (see the test).
fn rc_sine() -> (Circuit, f64) {
    let omega = 1.0 / TAU;
    let frequency = omega / (2.0 * std::f64::consts::PI);
    let period = 1.0 / frequency;
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "V1",
        input,
        ground,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 1.0,
            frequency,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);
    (circuit, period)
}

fn sine_options(period: f64, steps: usize) -> PssOptions {
    PssOptions {
        period,
        time_step: period / steps as f64,
        ..PssOptions::default()
    }
}

#[test]
fn analytic_rc_sine_matches_the_steady_state() {
    let (circuit, period) = rc_sine();
    let omega = 1.0 / TAU;
    // N = 2000 steps: h / tau = 2*pi/2000 ~= 3.1e-3. Backward Euler's global
    // error is O(h) on this scale -- a few times h/tau times the unit swing,
    // i.e. comfortably under 1e-2 -- on top of the 1e-6-relative Newton
    // tolerance. The asserted 1e-2 band is that derived BE bound; the
    // printed margin records how far inside it the run actually lands.
    let solution = circuit
        .periodic_steady_state(&sine_options(period, 2000), AccuracyMode::Moderate)
        .unwrap();
    println!(
        "rc-sine: shooting={} evals={} newton={} residual={:e}",
        solution.shooting_iterations,
        solution.period_evaluations,
        solution.newton_iterations,
        solution.residual_ratio
    );
    assert!(solution.residual_ratio <= 1.0, "residual {solution:?}");
    assert!(
        solution.period_evaluations <= 1_000,
        "evaluations {} over the default budget print",
        solution.period_evaluations
    );
    assert_eq!(solution.times.len(), 2001);
    assert_eq!(solution.times[0], 0.0);
    assert!(
        (solution.times.last().unwrap() - period).abs() <= 1e-9 * period,
        "last tau {} vs period {period}",
        solution.times.last().unwrap()
    );

    // omega * tau = 1: |H| = 1/sqrt(2), phase(H) = -pi/4, so the exact
    // steady state is sin(omega t - pi/4) / sqrt(2) and the input node is
    // the stamped sine itself.
    let out = solution.trace("out").unwrap();
    let input = solution.trace("in").unwrap();
    let mut worst = 0.0f64;
    for (index, &tau) in solution.times.iter().enumerate().skip(1) {
        let exact = (omega * tau - std::f64::consts::PI / 4.0).sin() / std::f64::consts::SQRT_2;
        worst = worst.max((out[index] - exact).abs());
        assert!(
            (input[index] - (omega * tau).sin()).abs() <= 1e-6,
            "input node not the stamped sine at tau={tau:e}"
        );
    }
    println!("rc-sine: worst |vout - analytic| = {worst:e} (asserted band 1e-2)");
    assert!(worst <= 1e-2, "worst error {worst}");

    // Endpoint periodicity: first vs last sample agree at the shooting
    // residual level (<= ~1e-6 weighted), asserted with margin at 1e-4.
    let periodicity = (out.last().unwrap() - out[0]).abs();
    println!("rc-sine: endpoint periodicity |v(T) - v(0)| = {periodicity:e}");
    assert!(periodicity <= 1e-4, "periodicity {periodicity}");

    // The warmup run above converges by Picard sweeps (the period is
    // 2*pi*tau, so four sweeps decay the seed error by e^-25). With no
    // warmup the FD-Newton path itself must converge on this analytic
    // fixture -- that is the shooting gate, exercised directly.
    let cold = circuit
        .periodic_steady_state(
            &PssOptions {
                warmup_periods: 0,
                ..sine_options(period, 2000)
            },
            AccuracyMode::Moderate,
        )
        .unwrap();
    println!(
        "rc-sine cold (no warmup): shooting={} evals={} residual={:e}",
        cold.shooting_iterations, cold.period_evaluations, cold.residual_ratio
    );
    assert!(
        cold.shooting_iterations >= 1,
        "FD Newton never updated: {cold:?}"
    );
    assert!(cold.residual_ratio <= 1.0, "residual {cold:?}");
    assert!(cold.period_evaluations <= 1_000);
    let cold_out = cold.trace("out").unwrap();
    let mut cold_worst = 0.0f64;
    for (index, &tau) in cold.times.iter().enumerate().skip(1) {
        let exact = (omega * tau - std::f64::consts::PI / 4.0).sin() / std::f64::consts::SQRT_2;
        cold_worst = cold_worst.max((cold_out[index] - exact).abs());
    }
    println!("rc-sine cold: worst |vout - analytic| = {cold_worst:e}");
    assert!(cold_worst <= 1e-2, "cold worst error {cold_worst}");
}

#[test]
fn pulse_driven_rc_matches_the_segment_exponential_map() {
    // Unit pulse, 2 ms high / 8 ms low, period 10 ms = 10 tau, zero rise and
    // fall. The exact periodic state follows from the segment exponential
    // map (below); the BE run uses N = 2000 steps (h/tau = 5e-3).
    let period = 10e-3;
    let high = 2e-3;
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "V1",
        input,
        ground,
        Waveform::Pulse {
            initial: 0.0,
            pulsed: 1.0,
            delay: 0.0,
            rise: 0.0,
            fall: 0.0,
            width: high,
            period,
        },
    );
    circuit.resistor("R1", input, output, 1000.0);
    circuit.capacitor("C1", output, ground, 1e-6);

    let options = PssOptions {
        period,
        time_step: period / 2000.0,
        ..PssOptions::default()
    };
    let solution = circuit
        .periodic_steady_state(&options, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "rc-pulse: shooting={} evals={} newton={} residual={:e}",
        solution.shooting_iterations,
        solution.period_evaluations,
        solution.newton_iterations,
        solution.residual_ratio
    );
    assert!(solution.residual_ratio <= 1.0, "residual {solution:?}");
    assert!(solution.period_evaluations <= 1_000);

    // Segment exponential map, evaluated in-test: with a = high time and
    // b = period - a, the state at the start of the high segment obeys
    // v0 = e^{-b/tau} (1 + (v0 - 1) e^{-a/tau}).
    let a = high;
    let b = period - high;
    let v0 = (-b / TAU).exp() * (1.0 - (-a / TAU).exp()) / (1.0 - (-period / TAU).exp());
    let v_high_end = 1.0 + (v0 - 1.0) * (-a / TAU).exp();
    let exact = |tau: f64| {
        if tau <= a {
            1.0 + (v0 - 1.0) * (-tau / TAU).exp()
        } else {
            v_high_end * (-(tau - a) / TAU).exp()
        }
    };
    // Tolerance derivation: BE global error O(h/tau) = 5e-3 of the swing,
    // plus one edge step at the falling edge whose end-stamp is already the
    // low level (the engine's pulse-edge semantics), another O(h/tau).
    // Asserted band 2e-2; the printed worst error records the margin.
    let out = solution.trace("out").unwrap();
    let mut worst = 0.0f64;
    for (index, &tau) in solution.times.iter().enumerate() {
        worst = worst.max((out[index] - exact(tau)).abs());
    }
    println!("rc-pulse: worst |vout - analytic| = {worst:e} (asserted band 2e-2)");
    assert!(worst <= 2e-2, "worst error {worst}");

    let periodicity = (out.last().unwrap() - out[0]).abs();
    println!("rc-pulse: endpoint periodicity = {periodicity:e}");
    assert!(periodicity <= 1e-4, "periodicity {periodicity}");
    assert_eq!(solution.phase_time, 0.0);
}

fn nmos(lambda: f64) -> MosfetModel {
    MosfetModel {
        lambda,
        ..MosfetModel::nmos(0.4, 1.0e-3)
    }
}

fn pmos(lambda: f64) -> MosfetModel {
    MosfetModel {
        lambda,
        ..MosfetModel::pmos(0.4, 5.0e-4)
    }
}

#[test]
fn pulse_driven_inverter_converges_with_direct_newton_only() {
    // Nonlinear smoke / spike gate: one CMOS inverter (the modules.rs
    // fixture pattern, without any kick) driven by a periodic pulse. The
    // fixed-step transient solves this through its gmin-ladder robust step;
    // PSS inner steps are direct Newton only, so convergence here is the
    // gate evidence that the ladder is not load-bearing for this fixture.
    let vdd_value = 2.0;
    // 20 ns period (10 ns per half-cycle): long compared with the loaded
    // inverter's delay, so the output settles at both rails between edges.
    let period = 20.0e-9;
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, vdd_value);
    circuit.voltage_waveform(
        "VIN",
        input,
        ground,
        Waveform::Pulse {
            initial: 0.0,
            pulsed: vdd_value,
            delay: 0.0,
            rise: 1.0e-10,
            fall: 1.0e-10,
            width: 10.0e-9,
            period,
        },
    );
    circuit.mosfet("MN", output, input, ground, ground, 10.0, 1.0, nmos(0.02));
    circuit.mosfet("MP", output, input, vdd, vdd, 20.0, 1.0, pmos(0.02));
    circuit.capacitor("CL", output, ground, 10.0e-12);

    // Fixed-step tran on the same fixture succeeds (the ladder path); PSS
    // must converge too, within the default budgets.
    let tran = circuit.transient(1.0e-11, period).unwrap();
    let tran_out = tran.trace("out").unwrap();
    assert!(
        tran_out.iter().copied().fold(f64::INFINITY, f64::min) < 0.2,
        "fixed tran never went low"
    );

    let options = PssOptions {
        period,
        time_step: period / 2000.0,
        ..PssOptions::default()
    };
    let solution = circuit
        .periodic_steady_state(&options, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "inverter-pss: shooting={} evals={} newton={} residual={:e}",
        solution.shooting_iterations,
        solution.period_evaluations,
        solution.newton_iterations,
        solution.residual_ratio
    );
    assert!(solution.residual_ratio <= 1.0, "residual {solution:?}");
    assert!(solution.period_evaluations <= 1_000);
    let out = solution.trace("out").unwrap();
    let minimum = out.iter().copied().fold(f64::INFINITY, f64::min);
    let maximum = out.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    println!("inverter-pss: out swing {minimum}..{maximum}");
    assert!(minimum < 0.2, "output never went low: {minimum}");
    assert!(maximum > 1.8, "output never went high: {maximum}");
    let periodicity = (out.last().unwrap() - out[0]).abs();
    println!("inverter-pss: endpoint periodicity = {periodicity:e}");
    assert!(periodicity <= 1e-3, "periodicity {periodicity}");
}

/// Builds a one-source circuit around `waveform` and runs PSS expecting a
/// named rejection containing every needle.
fn expect_pss_rejection(circuit: &Circuit, options: &PssOptions, needles: &[&str]) {
    let error = circuit
        .periodic_steady_state(options, AccuracyMode::Moderate)
        .expect_err("PSS must reject this circuit/options");
    let message = error.to_string();
    println!("rejection: {message}");
    for needle in needles {
        assert!(
            message.contains(needle),
            "message lacks '{needle}': {message}"
        );
    }
}

#[test]
fn period_detection_rejections_are_named() {
    let valid = PssOptions {
        period: 1e-3,
        time_step: 1e-5,
        ..PssOptions::default()
    };

    // Damped sine.
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VS",
            input,
            ground,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1e3,
                delay: 0.0,
                damping: 10.0,
            },
        );
        expect_pss_rejection(&circuit, &valid, &["damped sine", "VS"]);
    }

    // PWL source.
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VP",
            input,
            ground,
            Waveform::pwl(vec![(0.0, 0.0), (1e-3, 1.0)]).unwrap(),
        );
        expect_pss_rejection(&circuit, &valid, &["PWL", "VP"]);
    }

    // Single-shot pulse (period 0).
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VSHOT",
            input,
            ground,
            Waveform::Pulse {
                initial: 0.0,
                pulsed: 1.0,
                delay: 0.0,
                rise: 0.0,
                fall: 0.0,
                width: 1e-4,
                period: 0.0,
            },
        );
        expect_pss_rejection(&circuit, &valid, &["single-shot pulse", "VSHOT"]);
    }

    // Period not a common multiple of the fundamental (1 ms sine, 1.5 ms T;
    // the step still divides T exactly: 15 steps of 0.1 ms).
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VS",
            input,
            ground,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        let options = PssOptions {
            period: 1.5e-3,
            time_step: 1e-4,
            ..PssOptions::default()
        };
        expect_pss_rejection(&circuit, &options, &["not an integer multiple", "VS"]);
    }

    // Period not a multiple of the time step (1 ms period, 0.3 ms step).
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VS",
            input,
            ground,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        let options = PssOptions {
            period: 1e-3,
            time_step: 3e-4,
            ..PssOptions::default()
        };
        expect_pss_rejection(
            &circuit,
            &options,
            &["not an integer multiple of time_step"],
        );
    }

    // No periodic source (DC only): autonomous PSS is not supported.
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDC", input, ground, 1.0);
        circuit.resistor("R1", input, output, 1e3);
        circuit.resistor("R2", output, ground, 1e3);
        expect_pss_rejection(
            &circuit,
            &valid,
            &[
                "no periodic source: autonomous PSS requires a period + phase \
                 condition, not supported",
            ],
        );
    }

    // Verilog-A element present (idt committed state is not in x), here
    // alongside an otherwise valid sine source.
    {
        const VA_RESISTOR: &str = "\
module va_resistor(p, n);
  parameter real r = 1k;
  analog begin
    I(p,n) <+ V(p,n) / r;
  end
endmodule
";
        let module = parse_verilog_a(VA_RESISTOR).unwrap();
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VS",
            input,
            ground,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit
            .verilog_a("RVA", &module, &[(0, input), (1, output)], &BTreeMap::new())
            .unwrap();
        circuit.resistor("R2", output, ground, 1e3);
        expect_pss_rejection(&circuit, &valid, &["Verilog-A", "idt"]);
    }
}

#[test]
fn tiny_evaluation_budget_fails_with_named_nonconvergence() {
    let (circuit, period) = rc_sine();
    let options = PssOptions {
        max_period_evaluations: 1,
        ..sine_options(period, 2000)
    };
    let error = circuit
        .periodic_steady_state(&options, AccuracyMode::Moderate)
        .expect_err("one period evaluation cannot reach the steady state");
    let message = error.to_string();
    println!("tiny budget: {message}");
    assert!(message.contains("budget exhausted"), "{message}");
    assert!(message.contains("did not converge"), "{message}");
    assert!(message.contains("residual_ratio"), "{message}");
    assert!(message.contains("period_evaluations"), "{message}");
}

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp(label: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-pss-{label}-{}-{}",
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

/// Stored sine-RC schematic: 1 kHz unit sine through 1 k into 1 uF
/// (tau = 1 ms, period = tau), inside a project with a real snapshot so
/// persisted runs are available.
fn rc_sine_project() -> PathBuf {
    let root = unique_temp("rcsine");
    icstudio_project::ProjectStore::create(
        &root,
        "pss-demo",
        icstudio_project::ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
    )
    .unwrap();
    let schematic = Schematic::new("rcsine")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "0")
                .unwrap()
                .with_parameter("waveform", "sine:0,1,1k,0,0")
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
    SchematicStore::save(&root, 0, &schematic).unwrap();
    root
}

/// Last `-`-separated segment of a run id: the input hash.
fn run_hash(summary: &icstudio_spice::SimulationSummary) -> &str {
    summary.run_id().rsplit('-').next().unwrap()
}

#[test]
fn simulate_pss_end_to_end_identity_and_persisted_manifest() {
    let root = rc_sine_project();
    let period = 1e-3;
    let time_step = period / 200.0;

    // Same h and T as a tran run: the PSS run id hash differs (its identity
    // text folds period/time-step under `pss`), and repeating the PSS run
    // is stable. Legacy tran JSON carries no pss block.
    let tran =
        run_simulation(&root, &SimulationRequest::tran("rcsine", time_step, period)).unwrap();
    assert_eq!(tran.analysis(), "tran");
    assert!(tran.pss().is_none());
    assert!(
        !tran.to_json().contains("\"pss\""),
        "legacy tran JSON gained a pss block: {}",
        tran.to_json()
    );

    let summary =
        run_simulation(&root, &SimulationRequest::pss("rcsine", period, time_step)).unwrap();
    println!("pss summary: {}", summary.to_json());
    assert_eq!(summary.analysis(), "pss");
    assert_ne!(
        run_hash(&summary),
        run_hash(&tran),
        "pss identity text collides with tran at same h/T"
    );
    let counters = summary.pss().expect("pss counters");
    assert!((counters.period - period).abs() <= 1e-12 * period);
    assert!(counters.residual_ratio <= 1.0, "{counters:?}");
    assert!(counters.period_evaluations <= 1_000);
    let json = summary.to_json();
    assert!(json.contains("\"analysis\":\"pss\""), "{json}");
    assert!(json.contains("\"pss\":{\"period\":"), "{json}");
    assert!(json.contains("\"shootingIterations\":"), "{json}");
    assert!(json.contains("\"periodEvaluations\":"), "{json}");
    assert!(json.contains("\"residualRatio\":"), "{json}");

    // Stability: the identical request reproduces the identical run.
    let again =
        run_simulation(&root, &SimulationRequest::pss("rcsine", period, time_step)).unwrap();
    assert_eq!(again.run_id(), summary.run_id());
    assert_eq!(again.to_json(), summary.to_json());

    // Adaptive step control stays tran-only: pss inherits the named request
    // rejection.
    let error = run_simulation(
        &root,
        &SimulationRequest::pss("rcsine", period, time_step).with_adaptive(true),
    )
    .unwrap_err();
    assert_eq!(
        error.kind(),
        icstudio_spice::SimulationErrorKind::Request,
        "{error}"
    );
    assert!(
        error
            .message()
            .contains("adaptive is only supported for tran"),
        "{error}"
    );

    // Persisted: the result-set manifest names analysis `pss`.
    let persisted = run_simulation(
        &root,
        &SimulationRequest::pss("rcsine", period, time_step).with_persist(true),
    )
    .unwrap();
    assert_eq!(persisted.run_id(), summary.run_id());
    assert_eq!(persisted.persisted_run(), Some(summary.run_id()));
    let stored = icstudio_results::ResultStore::open(&results_root(&root).join(summary.run_id()))
        .expect("persisted pss result set");
    assert_eq!(stored.manifest().analysis, "pss");
    assert_eq!(stored.manifest().run_id, summary.run_id());

    let _ = std::fs::remove_dir_all(root);
}
