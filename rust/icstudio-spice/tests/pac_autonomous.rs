//! Autonomous-trajectory PAC/PXF/PNoise gates (bounded subset):
//! solved-period identity, step/H convergence at fixed rho offsets
//! from the solved harmonics, PXF/PAC identity, the rho >= 3e-2
//! guard refusals by surface label, the PNoise log-slope near the
//! m = 1 pole (white rho^-2; flicker POST rho^-3 in the dominated
//! limit), and the driven zero-amplitude-LO linguistics pin.
//!
//! Fixture: the `tests/pss_autonomous.rs` three-inverter ring
//! (one-shot kick, finished before the shooting window) plus a
//! zero-DC `IPROBE` current source at `n1` as the PAC/PXF probe
//! (a voltage probe would pin a ring node; the current probe's
//! stored value is zero, so it participates in the trajectory
//! exactly as the kick does on the seed only).

use icstudio_spice::{
    AccuracyMode, AutonomousPssOptions, Circuit, Element, MosfetModel, NoiseParameters, PacOptions,
    PacTrajectory, PnoiseOptions, PssOptions, PxfOptions, Waveform,
};

const VDD: f64 = 2.0;
/// Initial-period guess passed on every autonomous call (~8.5 ns
/// crossing estimate of the ring; autonomous PSS re-estimates from
/// its seed, so the guess need only be in bounds).
const PERIOD_GUESS: f64 = 8.5e-9;
const RHO_MIN: f64 = 3.0e-2;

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

fn inverter(
    circuit: &mut Circuit,
    stage: &str,
    input: usize,
    output: usize,
    vdd: usize,
    ground: usize,
) {
    circuit.mosfet(
        &format!("MN{stage}"),
        output,
        input,
        ground,
        ground,
        10.0,
        1.0,
        nmos(0.02),
    );
    circuit.mosfet(
        &format!("MP{stage}"),
        output,
        input,
        vdd,
        vdd,
        20.0,
        1.0,
        pmos(0.02),
    );
}

/// Ring oscillator (pss_autonomous.rs shape): `with_kick` adds the
/// one-shot current kick that breaks the symmetric metastable
/// point; `with_probe` adds the zero-DC `IPROBE` at `n1`.
fn ring_oscillator(with_kick: bool, with_probe: bool) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let ground = circuit.ground();
    let nodes = [circuit.node("n1"), circuit.node("n2"), circuit.node("n3")];
    circuit.voltage_source("VDD", vdd, ground, VDD);
    inverter(&mut circuit, "1", nodes[0], nodes[1], vdd, ground);
    inverter(&mut circuit, "2", nodes[1], nodes[2], vdd, ground);
    inverter(&mut circuit, "3", nodes[2], nodes[0], vdd, ground);
    for (index, node) in nodes.iter().enumerate() {
        circuit.capacitor(&format!("CL{index}"), *node, ground, 10.0e-12);
    }
    if with_kick {
        circuit.current_source("KICK", nodes[0], ground, 0.0);
        for element in circuit.elements_mut() {
            if let Element::CurrentSource { name, waveform, .. } = element
                && name == "KICK"
            {
                *waveform = Some(Waveform::Pulse {
                    initial: 0.0,
                    pulsed: 1.0e-4,
                    delay: 0.0,
                    rise: 0.0,
                    fall: 0.0,
                    width: 2.0e-9,
                    period: 0.0,
                });
            }
        }
    }
    if with_probe {
        circuit.current_source("IPROBE", nodes[0], ground, 0.0);
    }
    circuit
}

/// Standalone autonomous PSS period at `steps` (the reference the
/// PAC-internal acquisition must reproduce exactly at the same
/// steps/accuracy/guess: the integrator builds its
/// `AutonomousPssOptions` from `..AutonomousPssOptions::default()`
/// exactly as here).
fn standalone_period(circuit: &Circuit, steps: usize) -> f64 {
    let options = AutonomousPssOptions {
        initial_period: PERIOD_GUESS,
        steps_per_period: steps,
        ..AutonomousPssOptions::default()
    };
    let solution = circuit
        .periodic_steady_state_autonomous(&options, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "standalone autonomous PSS steps={steps}: period={:e} shooting={} evals={} residual={:e}",
        solution.period,
        solution.shooting_iterations,
        solution.period_evaluations,
        solution.residual_ratio
    );
    solution.period
}

fn pac(
    circuit: &Circuit,
    frequencies: Vec<f64>,
    harmonics: usize,
    steps: usize,
) -> icstudio_spice::PacSolution {
    let options = PacOptions {
        period: PERIOD_GUESS,
        harmonics,
        input_source: "IPROBE".to_string(),
        input_frequencies: frequencies,
    };
    circuit
        .periodic_ac_with_trajectory(
            &options,
            PacTrajectory::PssAutonomous {
                steps_per_period: steps,
            },
            AccuracyMode::Moderate,
        )
        .unwrap()
}

fn k0_mag(solution: &icstudio_spice::PacSolution, frequency_index: usize, node: &str) -> f64 {
    solution
        .value_at(frequency_index, 0, node)
        .unwrap()
        .magnitude()
}

/// Gate 1: the PAC solution period is the standalone autonomous
/// PSS period, exactly (same guess/steps/accuracy/default budgets
/// => the same deterministic shooting solve).
#[test]
fn solved_period_identity_matches_standalone_autonomous_pss() {
    let circuit = ring_oscillator(true, true);
    let steps = 1000usize;
    let standalone = standalone_period(&circuit, steps);
    let f0 = 1.0 / standalone;
    let solution = pac(&circuit, vec![f0 * 1.1], 5, steps);
    println!(
        "gate1: standalone={standalone:e} pac.period={:e} guess={PERIOD_GUESS:e} \
         diff_from_guess_rel={:e} k0n1={:e} residual={:e}",
        solution.period,
        (solution.period - PERIOD_GUESS) / PERIOD_GUESS,
        k0_mag(&solution, 0, "n1"),
        solution.residual_ratio
    );
    assert_eq!(
        solution.period, standalone,
        "PAC autonomous period must echo the solved period exactly"
    );
    assert_eq!(
        solution.trajectory,
        PacTrajectory::PssAutonomous {
            steps_per_period: steps
        }
    );
}

/// Gate 2: step-doubling N=1000 vs 4000 at fixed absolute
/// frequencies (set from the N=1000 solved f0). BE trajectory
/// error is O(h), so the finer run is the reference; band 10% is
/// the decided gate band (probe measured 0.6% at rho=0.1 and
/// 2.6% at rho=0.03).
#[test]
fn step_doubling_1000_vs_4000_at_fixed_frequencies() {
    let circuit = ring_oscillator(true, true);
    let reference_period = standalone_period(&circuit, 1000);
    let f0 = 1.0 / reference_period;
    let frequencies = vec![f0 * (1.0 + 0.1), f0 * (1.0 + 0.03)];
    let coarse = pac(&circuit, frequencies.clone(), 5, 1000);
    let fine = pac(&circuit, frequencies.clone(), 5, 4000);
    println!(
        "gate2: period1000={:e} period4000={:e} rel_period_shift={:e}",
        coarse.period,
        fine.period,
        (fine.period - coarse.period) / coarse.period
    );
    for (index, rho) in [(0usize, 0.1f64), (1usize, 0.03f64)] {
        let (a, b) = (k0_mag(&coarse, index, "n1"), k0_mag(&fine, index, "n1"));
        let rel = (a - b).abs() / b;
        println!(
            "gate2 rho={rho}: f={:e} |X0_n1| N1000={a:e} N4000={b:e} rel_diff_vs_fine={rel:e} \
             (also n2: {:e} vs {:e})",
            frequencies[index],
            k0_mag(&coarse, index, "n2"),
            k0_mag(&fine, index, "n2")
        );
        assert!(
            rel <= 0.10,
            "rho={rho}: step-doubling rel diff {rel:e} exceeds the 10% gate band \
             (N1000={a:e}, N4000={b:e})"
        );
    }
}

/// Gate 3: H-convergence H=5 vs H=10 at rho=0.03, same steps and
/// fixed frequency. Band 20% (probe measured 6%): the wider block
/// adds sidebands toward the m=2H edge of the rho range, and the
/// truncation-regularized pole neighbourhood is H-sensitive, so
/// this band is looser than the step-doubling band by derivation.
#[test]
fn h_convergence_5_vs_10_at_rho_003() {
    let circuit = ring_oscillator(true, true);
    let reference_period = standalone_period(&circuit, 1000);
    let f = (1.0 / reference_period) * (1.0 + 0.03);
    let h5 = pac(&circuit, vec![f], 5, 1000);
    let h10 = pac(&circuit, vec![f], 10, 1000);
    let (a, b) = (k0_mag(&h5, 0, "n1"), k0_mag(&h10, 0, "n1"));
    let rel = (a - b).abs() / b;
    println!(
        "gate3 rho=0.03: f={f:e} H5 k0n1={a:e} (period {:e}) H10 k0n1={b:e} (period {:e}) \
         rel_diff_vs_H10={rel:e}",
        h5.period, h10.period
    );
    assert!(
        rel <= 0.20,
        "H-convergence rel diff {rel:e} exceeds the 20% gate band (H5={a:e}, H10={b:e})"
    );
}

/// Gate 4: PXF k=0 equals PAC at the same probe/frequency, 1e-9
/// relative (identical block system and deterministic trajectory
/// => the solves are the same arithmetic; the band is the
/// decided identity band).
#[test]
fn pxf_k0_matches_pac() {
    let circuit = ring_oscillator(true, true);
    let steps = 500usize;
    let reference_period = standalone_period(&circuit, steps);
    let f0 = 1.0 / reference_period;
    let frequencies = vec![f0 * 1.1, f0 * 1.03];
    let pac_solution = pac(&circuit, frequencies.clone(), 5, steps);
    let pxf_options = PxfOptions {
        period: PERIOD_GUESS,
        harmonics: 5,
        input_sources: vec!["IPROBE".to_string()],
        input_frequencies: frequencies.clone(),
    };
    let pxf_solution = circuit
        .periodic_pxf_with_trajectory(
            &pxf_options,
            PacTrajectory::PssAutonomous {
                steps_per_period: steps,
            },
            AccuracyMode::Moderate,
        )
        .unwrap();
    assert_eq!(pxf_solution.period, pac_solution.period);
    let mut worst_rel = 0.0f64;
    for (frequency_index, frequency) in frequencies.iter().enumerate() {
        for node in ["n1", "n2", "n3", "vdd"] {
            let a = pac_solution.value_at(frequency_index, 0, node).unwrap();
            let b = pxf_solution.value_at(0, frequency_index, 0, node).unwrap();
            let diff = (a - b).magnitude();
            let rel = if a.magnitude() > 0.0 {
                diff / a.magnitude()
            } else {
                diff
            };
            worst_rel = worst_rel.max(rel);
            println!(
                "gate4 f[{frequency_index}]={frequency:e} node={node}: pac={a:?} pxf={b:?} diff={diff:e}"
            );
        }
    }
    println!("gate4: worst rel diff = {worst_rel:e} (gate band 1e-9)");
    assert!(worst_rel <= 1e-9, "PXF k=0 vs PAC worst rel {worst_rel:e}");
}

fn pnoise_options(
    frequencies: Vec<f64>,
    noise: NoiseParameters,
    input_source: Option<String>,
    conversion_sideband: i32,
) -> PnoiseOptions {
    PnoiseOptions {
        period: PERIOD_GUESS,
        harmonics: 5,
        output_node: "n1".to_string(),
        output_frequencies: frequencies,
        noise,
        input_source,
        conversion_sideband,
    }
}

/// Gate 5: rho guard refusals by surface label. Frequencies are
/// computed from the SOLVED period (standalone run first at the
/// same step count the refused calls use, so the internal solved
/// period is bit-identical): rho in {0, 0.01, 0.029} at m=1 and
/// m=2H=10 refused on PAC input, PXF input, PNoise output, and
/// PNoise derived referral; rho=0.031 admitted everywhere.
#[test]
fn rho_guard_refusals_by_label_and_admission_at_0031() {
    let circuit = ring_oscillator(true, true);
    let steps = 200usize;
    let solved = standalone_period(&circuit, steps);
    let f0 = 1.0 / solved;
    let harmonics = 5usize;
    let trajectory = PacTrajectory::PssAutonomous {
        steps_per_period: steps,
    };
    let cases: Vec<(usize, f64)> = vec![
        (1, 0.0),
        (1, 0.01),
        (1, 0.029),
        (2 * harmonics, 0.0),
        (2 * harmonics, 0.01),
        (2 * harmonics, 0.029),
    ];
    let check = |message: &str, label: &str, frequency: f64, m: usize, rho: f64| {
        println!("refusal[{label}] m={m} rho={rho}: {message}");
        assert!(
            message.contains(label),
            "message lacks label '{label}': {message}"
        );
        assert!(
            message.contains(&format!("{frequency:e}")),
            "message lacks f={frequency:e}: {message}"
        );
        assert!(
            message.contains("f0_solved"),
            "message lacks f0_solved: {message}"
        );
        assert!(
            message.contains(&format!("nearest m = {m}")),
            "message lacks nearest m = {m}: {message}"
        );
        assert!(message.contains("rho = "), "message lacks rho: {message}");
        assert!(
            message.contains("RHO_MIN"),
            "message lacks RHO_MIN: {message}"
        );
        assert!(
            message.contains(&format!("{RHO_MIN:e}")),
            "message lacks RHO_MIN value {RHO_MIN:e}: {message}"
        );
        assert!(
            message.contains(&format!("harmonics H = {harmonics}")),
            "message lacks H: {message}"
        );
        assert!(
            message.contains("0<=m<=2H"),
            "message lacks range: {message}"
        );
    };

    for &(m, rho) in &cases {
        let f = f0 * (m as f64 + rho);
        // PAC input.
        let options = PacOptions {
            period: PERIOD_GUESS,
            harmonics,
            input_source: "IPROBE".to_string(),
            input_frequencies: vec![f],
        };
        let error = circuit
            .periodic_ac_with_trajectory(&options, trajectory, AccuracyMode::Moderate)
            .expect_err("PAC rho guard must refuse");
        check(&error.to_string(), "PAC autonomous", f, m, rho);
        // PXF input.
        let options = PxfOptions {
            period: PERIOD_GUESS,
            harmonics,
            input_sources: vec!["IPROBE".to_string()],
            input_frequencies: vec![f],
        };
        let error = circuit
            .periodic_pxf_with_trajectory(&options, trajectory, AccuracyMode::Moderate)
            .expect_err("PXF rho guard must refuse");
        check(&error.to_string(), "PXF autonomous", f, m, rho);
        // PNoise output.
        let options = pnoise_options(
            vec![f],
            NoiseParameters {
                flicker_kf: 0.0,
                ..NoiseParameters::default()
            },
            None,
            0,
        );
        let error = circuit
            .periodic_noise_with_trajectory(&options, trajectory, AccuracyMode::Moderate)
            .expect_err("PNoise rho guard must refuse");
        check(&error.to_string(), "PNoise autonomous", f, m, rho);
        // PNoise derived referral: kappa = 1, derived f_in set to
        // the guarded value (f_out = f_in + f0_solved).
        let f_out = f + f0;
        let options = pnoise_options(
            vec![f_out],
            NoiseParameters {
                flicker_kf: 0.0,
                ..NoiseParameters::default()
            },
            Some("IPROBE".to_string()),
            1,
        );
        let error = circuit
            .periodic_noise_with_trajectory(&options, trajectory, AccuracyMode::Moderate)
            .expect_err("PNoise derived rho guard must refuse");
        // The core recomputes f_in = f_out - kappa*f0_solved; that
        // subtraction can differ from the target f by an ulp, so
        // the named frequency is the recomputed derived value.
        check(
            &error.to_string(),
            "PNoise conversion autonomous",
            f_out - f0,
            m,
            rho,
        );
    }

    // Admitted at rho = 0.031 (just above RHO_MIN), m = 1.
    let f = f0 * (1.0 + 0.031);
    let options = PacOptions {
        period: PERIOD_GUESS,
        harmonics,
        input_source: "IPROBE".to_string(),
        input_frequencies: vec![f],
    };
    let admitted = circuit
        .periodic_ac_with_trajectory(&options, trajectory, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "admitted PAC rho=0.031: f={f:e} period={:e} k0n1={:e}",
        admitted.period,
        k0_mag(&admitted, 0, "n1")
    );
    let options = PxfOptions {
        period: PERIOD_GUESS,
        harmonics,
        input_sources: vec!["IPROBE".to_string()],
        input_frequencies: vec![f],
    };
    let admitted = circuit
        .periodic_pxf_with_trajectory(&options, trajectory, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "admitted PXF rho=0.031: f={f:e} period={:e} k0n1={:e}",
        admitted.period,
        admitted.value_at(0, 0, 0, "n1").unwrap().magnitude()
    );
    let options = pnoise_options(
        vec![f],
        NoiseParameters {
            flicker_kf: 0.0,
            ..NoiseParameters::default()
        },
        None,
        0,
    );
    let admitted = circuit
        .periodic_noise_with_trajectory(&options, trajectory, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "admitted PNoise rho=0.031: f={f:e} period={:e} density={:e}",
        admitted.period, admitted.output_density[0]
    );
    assert!(admitted.output_density[0].is_finite() && admitted.output_density[0] > 0.0);
    // Derived referral admitted: kappa = 1, f_in at rho=0.031 from
    // m=1 => f_out = f0*(2.031), itself rho=0.031 from m=2.
    let options = pnoise_options(
        vec![f + f0],
        NoiseParameters {
            flicker_kf: 0.0,
            ..NoiseParameters::default()
        },
        Some("IPROBE".to_string()),
        1,
    );
    let admitted = circuit
        .periodic_noise_with_trajectory(&options, trajectory, AccuracyMode::Moderate)
        .unwrap();
    let referred = admitted.input_referred.clone().unwrap();
    let derived = admitted.input_frequencies.clone().unwrap();
    println!(
        "admitted PNoise derived rho=0.031: f_in={:e} f_out={:e} density={:e} referred={:e}",
        derived[0],
        f + f0,
        admitted.output_density[0],
        referred[0]
    );
    assert!(
        (derived[0] - f).abs() <= 1e-9 * f,
        "derived axis from solved f0"
    );
    assert!(referred[0].is_finite() && referred[0] > 0.0);
}

/// Gate 6: PNoise log-slopes between rho=0.1 and rho=0.03 at m=1.
/// White: the pole transfer squared gives density ~ rho^-2, slope
/// -2 (decided band [-2.3, -1.7] absorbs the non-pole background).
/// Flicker (POST): the r=-1 term adds a 1/|f-f0| denominator, so
/// the flicker-dominated limit is rho^-3, slope -> -3 from above
/// (the rho^-2 background terms flatten it). The flicker run uses
/// KF = 1e-11 so the POST term actually dominates the white term
/// at ~1e8 Hz offsets (at the default KF = 1e-25 the flicker term
/// is ~1e-10 of the white term here and the slope would be the
/// white slope by construction; the printed flicker/white ratios
/// record the dominance directly).
#[test]
fn pnoise_slopes_white_minus2_flicker_toward_minus3() {
    let circuit = ring_oscillator(true, true);
    let steps = 1000usize;
    let solved = standalone_period(&circuit, steps);
    let f0 = 1.0 / solved;
    let frequencies = vec![f0 * (1.0 + 0.1), f0 * (1.0 + 0.03)];
    let trajectory = PacTrajectory::PssAutonomous {
        steps_per_period: steps,
    };
    let slope =
        |densities: &[f64]| -> f64 { (densities[1] / densities[0]).ln() / (0.03f64 / 0.1f64).ln() };

    let white_options = pnoise_options(
        frequencies.clone(),
        NoiseParameters {
            flicker_kf: 0.0,
            ..NoiseParameters::default()
        },
        None,
        0,
    );
    let white = circuit
        .periodic_noise_with_trajectory(&white_options, trajectory, AccuracyMode::Moderate)
        .unwrap();
    let white_slope = slope(&white.output_density);
    println!(
        "gate6 white KF=0: period={:e} S(rho=0.1)={:e} S(rho=0.03)={:e} slope={white_slope:e}",
        white.period, white.output_density[0], white.output_density[1]
    );
    assert!(
        (-2.3..=-1.7).contains(&white_slope),
        "white slope {white_slope:e} outside [-2.3, -1.7] (densities {:?})",
        white.output_density
    );

    let flicker_options = pnoise_options(
        frequencies.clone(),
        NoiseParameters {
            flicker_kf: 1.0e-11,
            flicker_af: 1.0,
            ..NoiseParameters::default()
        },
        None,
        0,
    );
    let flicker = circuit
        .periodic_noise_with_trajectory(&flicker_options, trajectory, AccuracyMode::Moderate)
        .unwrap();
    let flicker_slope = slope(&flicker.output_density);
    println!(
        "gate6 flicker KF=1e-11: S(rho=0.1)={:e} S(rho=0.03)={:e} slope={flicker_slope:e} \
         flicker/white ratios = [{:e}, {:e}] (limit -3)",
        flicker.output_density[0],
        flicker.output_density[1],
        flicker.output_density[0] / white.output_density[0],
        flicker.output_density[1] / white.output_density[1]
    );
    assert!(
        flicker_slope < white_slope,
        "flicker slope {flicker_slope:e} must be steeper than white slope {white_slope:e}"
    );
    assert!(
        flicker_slope < -2.3,
        "flicker slope {flicker_slope:e} must pass the white band toward the -3 limit"
    );
}

/// Gate 7 (linguistics pin): the driven-PSS shortcut does NOT
/// yield the cycle. A zero-amplitude sine current source at
/// 1/T_guess satisfies the driven entry's periodic-source rule,
/// but driven shooting seeded at the operating point (the ring's
/// symmetric metastable point, no kick) converges immediately to
/// the flat fixed-point trajectory — the autonomous entry (with
/// its seed transient + kick) is the way to the limit cycle, and
/// this pins that a zero-amplitude LO cannot stand in for it.
#[test]
fn driven_zero_amplitude_lo_does_not_yield_cycle() {
    let mut circuit = ring_oscillator(false, false);
    let n1 = circuit.node("n1");
    circuit.current_waveform(
        "ILO",
        n1,
        circuit.ground(),
        Waveform::Sine {
            offset: 0.0,
            amplitude: 0.0,
            frequency: 1.0 / PERIOD_GUESS,
            delay: 0.0,
            damping: 0.0,
        },
    );
    let options = PssOptions {
        period: PERIOD_GUESS,
        time_step: PERIOD_GUESS / 200.0,
        ..PssOptions::default()
    };
    let solution = circuit
        .periodic_steady_state(&options, AccuracyMode::Moderate)
        .unwrap();
    let mut worst_swing = 0.0f64;
    for node in ["n1", "n2", "n3"] {
        let trace = solution.trace(node).unwrap();
        let min = trace.iter().copied().fold(f64::INFINITY, f64::min);
        let max = trace.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        worst_swing = worst_swing.max(max - min);
        println!(
            "gate7 driven zero-amp LO: node={node} swing={:e} (min {min:e} max {max:e}) \
             shooting={} residual={:e}",
            max - min,
            solution.shooting_iterations,
            solution.residual_ratio
        );
    }
    assert!(
        worst_swing < 1e-6,
        "driven zero-amplitude LO must stay flat (worst swing {worst_swing:e} V), \
         not yield the limit cycle"
    );
}
