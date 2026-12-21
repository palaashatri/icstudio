//! PAC phase-2 spike gates S6a/S6b/S6c: PSS-trajectory PAC against
//! step-doubling, HB PAC, and a Richardson tran+DFT reference (see
//! `src/pac.rs`). Every gate prints its measured values; bands are
//! derived in-test reusing the S2 derivation in `tests/pac.rs`:
//! `B_k = u_k + d_k + lin_k` with `u_k = |X_{h/2} - X_h|` (Richardson
//! tran uncertainty, BE first order), `d_k` the measured truncation
//! change (`|PAC_H5 - PAC_H10|` on the sine fixture; the analogous
//! PSS `|PAC_H5 - PAC_H10|` on the pulse fixture, where HB cannot
//! run), and `lin_k = |X_{h/2}(A) - X_{h/2}(A/2)|` (finite-amplitude
//! effect at the probe).

use std::time::Instant;

use icstudio_spice::{
    AccuracyMode, Circuit, Complex, DiodeModel, PacOptions, PacTrajectory, PxfOptions, Waveform,
};

const PERIOD: f64 = 1.0e-3;
const F_IN: f64 = 1_125.0;

/// Biased diode detector (the `tests/pac.rs` S2 shape) with a
/// distinct probe current source at the output node. `pulse_delay`
/// `None` is the sine LO; `Some(delay)` is a periodic pulse LO
/// (HB rejects it; PSS accepts it): 0.7 V low / 1.3 V high, 10 us
/// rise/fall, 480 us high plateau, 1 ms period — every edge aligns
/// to the 2000/4000/8000-step grids used below (delay 0.25 ms is
/// also a grid multiple at those counts).
fn diode_detector(probe_amplitude: Option<f64>, pulse_delay: Option<f64>) -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    match pulse_delay {
        Some(delay) => {
            circuit.voltage_waveform(
                "V1",
                input,
                ground,
                Waveform::Pulse {
                    initial: 0.7,
                    pulsed: 1.3,
                    delay,
                    rise: 1.0e-5,
                    fall: 1.0e-5,
                    width: 4.8e-4,
                    period: PERIOD,
                },
            );
        }
        None => {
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
        }
    }
    circuit.resistor("R1", input, output, 1_000.0);
    circuit.diode("D1", output, ground, DiodeModel::default());
    circuit.resistor("R2", output, ground, 1_000.0);
    circuit.capacitor("C1", output, ground, 1.0e-7);
    match probe_amplitude {
        Some(amplitude) => {
            circuit.current_waveform(
                "IPROBE",
                output,
                ground,
                Waveform::Sine {
                    offset: 0.0,
                    amplitude,
                    frequency: F_IN,
                    delay: 0.0,
                    damping: 0.0,
                },
            );
        }
        None => {
            circuit.current_source("IPROBE", output, ground, 0.0);
        }
    }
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

/// Transient+DFT sideband reference, per unit probe phasor (copied
/// from `tests/pac.rs`; the probe sine phasor is `-j * amplitude`).
/// Emitted transient samples stay on the uniform grid (breakpoint
/// steps are internal), so index arithmetic matches `tests/pac.rs`.
#[allow(clippy::too_many_arguments)]
fn tran_sidebands(
    circuit: &Circuit,
    steps_per_period: usize,
    settle_periods: usize,
    window_periods: usize,
    amplitude: f64,
    harmonics: usize,
    node: &str,
) -> Vec<Complex> {
    let h = PERIOD / steps_per_period as f64;
    let stop = (settle_periods + window_periods) as f64 * PERIOD;
    let solution = circuit.transient(h, stop).unwrap();
    let values = solution.trace(node).unwrap();
    let start = settle_periods * steps_per_period;
    let count = window_periods * steps_per_period;
    assert!(
        solution.times.len() > start + count,
        "tran grid too short: {} points, need {}",
        solution.times.len(),
        start + count + 1
    );
    let f0 = 1.0 / PERIOD;
    let probe_phasor = Complex::new(0.0, -amplitude);
    let mut estimates = Vec::with_capacity(2 * harmonics + 1);
    for k in -(harmonics as i64)..=(harmonics as i64) {
        let nu = F_IN + k as f64 * f0;
        let frequency = nu.abs();
        let mut sum = Complex::ZERO;
        for m in 0..count {
            let t = solution.times[start + m];
            sum = sum
                + Complex::polar(
                    values[start + m],
                    -2.0 * std::f64::consts::PI * frequency * t,
                );
        }
        let coeff = sum * Complex::real(2.0 / count as f64);
        estimates.push(if nu > 0.0 {
            coeff / probe_phasor
        } else {
            coeff.conj() / probe_phasor
        });
    }
    estimates
}

/// S2 reference ingredients for one fixture: `(extrapolated, u, lin)`
/// per `k + 5` index at `H = 5` (probe amplitude `1e-6` A, the S2
/// certifying choice: ~0.4 mV swing, halving check certifies the
/// linearisation).
fn s2_reference(pulse_delay: Option<f64>) -> (Vec<Complex>, Vec<f64>, Vec<f64>) {
    let amplitude = 1.0e-6;
    let tran_h = diode_detector(Some(amplitude), pulse_delay);
    let est_h = tran_sidebands(&tran_h, 2_000, 8, 8, amplitude, 5, "out");
    let est_h2 = tran_sidebands(&tran_h, 4_000, 8, 8, amplitude, 5, "out");
    let tran_half = diode_detector(Some(amplitude / 2.0), pulse_delay);
    let est_half_h2 = tran_sidebands(&tran_half, 4_000, 8, 8, amplitude / 2.0, 5, "out");
    let extrapolated: Vec<Complex> = est_h2
        .iter()
        .zip(est_h.iter())
        .map(|(h2, h)| *h2 * Complex::real(2.0) - *h)
        .collect();
    let uncertainty: Vec<f64> = est_h2
        .iter()
        .zip(est_h.iter())
        .map(|(h2, h)| (*h2 - *h).magnitude())
        .collect();
    let linearity: Vec<f64> = est_half_h2
        .iter()
        .zip(est_h2.iter())
        .map(|(half, h2)| (*half - *h2).magnitude())
        .collect();
    (extrapolated, uncertainty, linearity)
}

#[test]
fn s6a_s6b_sine_step_doubling_and_hb_agreement() {
    // S6a (step-doubling) + S6b (PSS-vs-HB agreement) on the S2 sine
    // diode fixture, `k = -2..=2`, `H = 5`, zero LO delay (so the
    // PSS phase origin coincides with HB's and complex values are
    // directly comparable; magnitudes are the gated quantities).
    //
    // Accuracy: HB runs at Liberal exactly as S2 (at Moderate this
    // fixture's HB tail refuses by name). PSS-trajectory PAC runs at
    // Moderate so the shooting tolerance (1e-6 relative) does not
    // plateau the step-doubling difference above the BE `O(h)` term
    // being measured; the PAC block acceptance at Moderate is a
    // direct-LU residual check and passes (printed).
    //
    // Band per k: `B_k = u_k + d_k + lin_k` (S2 derivation; `d_k` is
    // `|HB_H5 - HB_H10|` here). Gates: `| |PAC_PSS(N)| - |PAC_PSS(2N)|
    // | <= B_k` for the `2000v4000`, `4000v10000` (printed pair), and
    // `10000v20000` doublings, and `| |PAC_PSS(20000)| - |HB_H5| |
    // <= B_k`. Wall times are printed per run; the `N = 20000` run
    // is the measured-cost evidence for the step-count cap.
    let circuit = diode_detector(None, None);
    let started = Instant::now();
    let hb5 = circuit
        .periodic_ac(&pac_options(5), AccuracyMode::Liberal)
        .unwrap();
    let hb5_t = started.elapsed().as_secs_f64();
    let started = Instant::now();
    let hb10 = circuit
        .periodic_ac(&pac_options(10), AccuracyMode::Liberal)
        .unwrap();
    let hb10_t = started.elapsed().as_secs_f64();
    println!(
        "S6 sine HB5 t={hb5_t:e}s samples={} residual={:e} hb_newton={} traj={:?} \
         phase={:e} pss_evals={}",
        hb5.samples_per_period,
        hb5.residual_ratio,
        hb5.hb_newton_iterations,
        hb5.trajectory,
        hb5.trajectory_phase_time,
        hb5.pss_period_evaluations
    );
    println!(
        "S6 sine HB10 t={hb10_t:e}s samples={} residual={:e} hb_newton={}",
        hb10.samples_per_period, hb10.residual_ratio, hb10.hb_newton_iterations
    );
    assert!(hb5.residual_ratio <= 1.0 && hb10.residual_ratio <= 1.0);
    assert_eq!(hb5.trajectory, PacTrajectory::Hb);
    assert_eq!(hb5.trajectory_phase_time, 0.0);

    let (extrapolated, uncertainty, linearity) = s2_reference(None);
    let band = |k: i64| -> f64 {
        let index = (k + 5) as usize;
        let hdiff = (hb5.value_at(0, k as i32, "out").unwrap()
            - hb10.value_at(0, k as i32, "out").unwrap())
        .magnitude();
        uncertainty[index] + hdiff + linearity[index]
    };

    let mut pss_solutions: Vec<(usize, icstudio_spice::PacSolution)> = Vec::new();
    for steps in [2_000usize, 4_000, 10_000, 20_000] {
        let started = Instant::now();
        let sol = circuit
            .periodic_ac_with_trajectory(
                &pac_options(5),
                PacTrajectory::Pss {
                    steps_per_period: steps,
                },
                AccuracyMode::Moderate,
            )
            .unwrap();
        let elapsed = started.elapsed().as_secs_f64();
        println!(
            "S6 sine PSS N={steps} t={elapsed:e}s samples={} residual={:e} \
             shooting={} pss_evals={} pss_residual={:e} phase={:e} traj_steps_ok={}",
            sol.samples_per_period,
            sol.residual_ratio,
            sol.hb_newton_iterations,
            sol.pss_period_evaluations,
            sol.hb_residual_ratio,
            sol.trajectory_phase_time,
            sol.trajectory
                == PacTrajectory::Pss {
                    steps_per_period: steps
                }
        );
        assert_eq!(sol.samples_per_period, steps);
        assert_eq!(sol.trajectory_phase_time, 0.0);
        assert!(sol.residual_ratio <= 1.0);
        pss_solutions.push((steps, sol));
    }
    let pss_at = |steps: usize| {
        &pss_solutions
            .iter()
            .find(|(n, _)| *n == steps)
            .expect("recorded PSS run")
            .1
    };

    let mut largest_ref = 0.0f64;
    let mut band_max = 0.0f64;
    let mut worst_s6a_ratio = 0.0f64;
    let mut worst_s6b_ratio = 0.0f64;
    for k in -5i64..=5 {
        let index = (k + 5) as usize;
        let b = band(k);
        let hb = hb5.value_at(0, k as i32, "out").unwrap();
        let big = pss_at(20_000).value_at(0, k as i32, "out").unwrap();
        println!(
            "S6 sine k={k}: |ref|={:e} u={:e} lin={:e} band={b:e} |hb5|={:e} \
             hb5_err_vs_ref={:e} PSS20000: |v|={:e} magdiff_vs_hb5={:e} \
             cxdiff_vs_hb5={:e} cxerr_vs_ref={:e}",
            extrapolated[index].magnitude(),
            uncertainty[index],
            linearity[index],
            hb.magnitude(),
            (hb - extrapolated[index]).magnitude(),
            big.magnitude(),
            (big.magnitude() - hb.magnitude()).abs(),
            (big - hb).magnitude(),
            (big - extrapolated[index]).magnitude()
        );
        if (-2..=2).contains(&k) {
            largest_ref = largest_ref.max(extrapolated[index].magnitude());
            band_max = band_max.max(b);
            assert!(
                linearity[index] <= uncertainty[index],
                "k={k}: finite-amplitude effect {:e} over Richardson uncertainty {:e}",
                linearity[index],
                uncertainty[index]
            );
            // S6b: PSS (largest affordable N) vs HB, magnitudes.
            let s6b_diff = (big.magnitude() - hb.magnitude()).abs();
            worst_s6b_ratio = worst_s6b_ratio.max(s6b_diff / b);
            assert!(
                s6b_diff <= b,
                "S6b k={k}: |PAC_PSS(20000)| vs |PAC_HB5| magnitude diff {s6b_diff:e} \
                 over S2-derived band {b:e} (u={:e} + lin={:e} + hdiff allowance)",
                uncertainty[index],
                linearity[index]
            );
        }
    }

    // S6a: step-doubling magnitude diffs per pair, gated v. B_k.
    for (n_lo, n_hi) in [(2_000usize, 4_000usize), (4_000, 10_000), (10_000, 20_000)] {
        for k in -2i64..=2 {
            let va = pss_at(n_lo).value_at(0, k as i32, "out").unwrap();
            let vb = pss_at(n_hi).value_at(0, k as i32, "out").unwrap();
            let b = band(k);
            let magdiff = (va.magnitude() - vb.magnitude()).abs();
            let ratio = magdiff / b;
            if n_lo == 2_000 {
                worst_s6a_ratio = worst_s6a_ratio.max(ratio);
            }
            println!(
                "S6a sine doubling {n_lo}v{n_hi} k={k}: magdiff={magdiff:e} \
                 cxdiff={:e} band={b:e} magdiff/band={ratio:e}",
                (va - vb).magnitude()
            );
            assert!(
                magdiff <= b,
                "S6a k={k}: step-doubling {n_lo}v{n_hi} magnitude diff {magdiff:e} \
                 over S2-derived band {b:e}"
            );
        }
    }
    println!(
        "S6 sine summary: largest |ref| (k=-2..2)={largest_ref:e} band_max={band_max:e} \
         worst S6a(2000v4000) diff/band={worst_s6a_ratio:e} worst S6b diff/band={worst_s6b_ratio:e}"
    );
}

#[test]
fn s6c_pulse_lo_capability() {
    // S6c: pulse-LO PAC — the phase-2 capability HB cannot represent.
    // HB must reject the pulse fixture by name; PSS-trajectory PAC
    // must produce finite sidebands matching the Richardson tran+DFT
    // reference.
    //
    // Fixture/H choice (measured, printed): at `H = 5` the pulse
    // spectrum's sideband truncation error (~1 unit at k=-2..2, vs
    // band ingredients u~0.03-0.09) dominates; at `H = 10` the error
    // vs the reference falls to ~0.1 (see printed H5/H10 errors), so
    // `H = 10` is the primary result and `d_k = |PSS_H5 - PSS_H10|`
    // (same trajectory, N=4000) is its S2-style truncation allowance
    // in `B_k = u_k + d_k + lin_k`. All runs at Moderate (see S6a
    // note). A delayed-pulse sub-check (delay = period/4) verifies
    // the phase-origin convention: `trajectory_phase_time` records
    // the delay and sideband *magnitudes* match the zero-delay run
    // inside the same band (complex values rotate, magnitudes do not).
    let circuit = diode_detector(None, Some(0.0));
    let hb_err = circuit
        .periodic_ac(&pac_options(5), AccuracyMode::Liberal)
        .expect_err("HB must reject the pulse LO by name");
    println!("S6c pulse HB rejection (expected): {hb_err}");
    assert!(hb_err.0.contains("pulse"), "{hb_err}");

    let (extrapolated, uncertainty, linearity) = s2_reference(Some(0.0));

    let run_pss = |circuit: &Circuit, harmonics: usize, steps: usize| {
        let started = Instant::now();
        let sol = circuit
            .periodic_ac_with_trajectory(
                &pac_options(harmonics),
                PacTrajectory::Pss {
                    steps_per_period: steps,
                },
                AccuracyMode::Moderate,
            )
            .unwrap();
        let elapsed = started.elapsed().as_secs_f64();
        println!(
            "S6c pulse PSS H={harmonics} N={steps} t={elapsed:e}s samples={} \
             residual={:e} tail={:e} shooting={} pss_evals={} pss_residual={:e} phase={:e}",
            sol.samples_per_period,
            sol.residual_ratio,
            sol.tail_ratio,
            sol.hb_newton_iterations,
            sol.pss_period_evaluations,
            sol.hb_residual_ratio,
            sol.trajectory_phase_time
        );
        assert_eq!(sol.samples_per_period, steps);
        assert!(sol.residual_ratio <= 1.0);
        sol
    };

    let pss_h5_4000 = run_pss(&circuit, 5, 4_000);
    let pss_h10_2000 = run_pss(&circuit, 10, 2_000);
    let pss_h10_4000 = run_pss(&circuit, 10, 4_000);
    assert_eq!(pss_h10_4000.trajectory_phase_time, 0.0);

    let band = |k: i64| -> f64 {
        let index = (k + 5) as usize;
        let d = (pss_h5_4000.value_at(0, k as i32, "out").unwrap()
            - pss_h10_4000.value_at(0, k as i32, "out").unwrap())
        .magnitude();
        uncertainty[index] + d + linearity[index]
    };

    let mut err5_max = 0.0f64;
    let mut err10_max = 0.0f64;
    let mut carrier = 0.0f64;
    let mut largest_nonzero = 0.0f64;
    let mut largest_nonzero_k = 0i64;
    for k in -5i64..=5 {
        let index = (k + 5) as usize;
        let v5 = pss_h5_4000.value_at(0, k as i32, "out").unwrap();
        let v10 = pss_h10_4000.value_at(0, k as i32, "out").unwrap();
        let err5 = (v5 - extrapolated[index]).magnitude();
        let err10 = (v10 - extrapolated[index]).magnitude();
        println!(
            "S6c pulse k={k}: |ref|={:e} u={:e} lin={:e} band={:e} H5: |v|={:e} \
             err_vs_ref={:e} H10: |v|={:e} err_vs_ref={:e} H5H10diff={:e}",
            extrapolated[index].magnitude(),
            uncertainty[index],
            linearity[index],
            band(k),
            v5.magnitude(),
            err5,
            v10.magnitude(),
            err10,
            (v5 - v10).magnitude()
        );
        assert!(v10.re.is_finite() && v10.im.is_finite(), "k={k} finite");
        if (-2..=2).contains(&k) {
            err5_max = err5_max.max(err5);
            err10_max = err10_max.max(err10);
            let b = band(k);
            assert!(
                linearity[index] <= uncertainty[index],
                "k={k}: lin {:e} over u {:e}",
                linearity[index],
                uncertainty[index]
            );
            assert!(
                err10 <= b,
                "S6c k={k}: PAC(PSS,H=10) error {err10:e} over derived band {b:e} \
                 (u={:e} + d_H5H10={:e} + lin={:e})",
                uncertainty[index],
                (v5 - v10).magnitude(),
                linearity[index]
            );
            if k == 0 {
                carrier = v10.magnitude();
            } else if v10.magnitude() > largest_nonzero {
                largest_nonzero = v10.magnitude();
                largest_nonzero_k = k;
            }
        }
    }
    println!(
        "S6c summary: max H5 err (k=-2..2)={err5_max:e} max H10 err={err10_max:e} \
         carrier |X0|={carrier:e} largest nonzero-k |X{largest_nonzero_k}|={largest_nonzero:e} \
         ratio_to_carrier={:e}",
        largest_nonzero / carrier
    );
    assert!(
        err10_max < err5_max,
        "H=10 must improve on H=5 (truncation evidence): {err10_max:e} vs {err5_max:e}"
    );
    // Real mixing, derived thresholds: the largest nonzero sideband
    // exceeds both the S2-usefulness fraction (2% of carrier, the
    // `tests/pac.rs` pattern) and its own derived band.
    assert!(
        largest_nonzero >= 0.02 * carrier,
        "largest nonzero-k sideband {largest_nonzero:e} below 2% of carrier {carrier:e}"
    );
    assert!(
        largest_nonzero > band(largest_nonzero_k),
        "largest nonzero-k sideband {largest_nonzero:e} not above its band {:e}",
        band(largest_nonzero_k)
    );

    // Step-doubling at H=10 (behavioural, gated v. the same bands).
    for k in -2i64..=2 {
        let va = pss_h10_2000.value_at(0, k as i32, "out").unwrap();
        let vb = pss_h10_4000.value_at(0, k as i32, "out").unwrap();
        let magdiff = (va.magnitude() - vb.magnitude()).abs();
        println!(
            "S6c pulse doubling H10 2000v4000 k={k}: magdiff={magdiff:e} band={:e}",
            band(k)
        );
        assert!(
            magdiff <= band(k),
            "S6c doubling k={k}: {magdiff:e} over band {:e}",
            band(k)
        );
    }

    // Delayed pulse: same fixture with delay = period/4. The PSS
    // phase origin moves to the delay; in the tau frame the whole
    // problem (LO waveform and probe phasor alike) is the zero-delay
    // problem, so magnitudes — and, as printed, the tau-frame
    // complex values — must agree with the zero-delay H=10 run
    // (absolute-frame phasors would rotate by the per-sideband
    // phase; magnitudes are frame-invariant either way).
    let delay = PERIOD / 4.0;
    let delayed = diode_detector(None, Some(delay));
    let sol_delayed = run_pss(&delayed, 10, 4_000);
    assert_eq!(sol_delayed.trajectory_phase_time, delay);
    for k in -2i64..=2 {
        let vd = sol_delayed.value_at(0, k as i32, "out").unwrap();
        let v0 = pss_h10_4000.value_at(0, k as i32, "out").unwrap();
        let magdiff = (vd.magnitude() - v0.magnitude()).abs();
        println!(
            "S6c delayed-pulse k={k}: phase={:e} |v_delayed|={:e} |v_zero|={:e} \
             magdiff={magdiff:e} cxdiff={:e} band={:e}",
            sol_delayed.trajectory_phase_time,
            vd.magnitude(),
            v0.magnitude(),
            (vd - v0).magnitude(),
            band(k)
        );
        assert!(
            magdiff <= band(k),
            "S6c delayed k={k}: magnitude diff {magdiff:e} over band {:e}",
            band(k)
        );
    }
}

#[test]
fn pss_trajectory_named_rejections_and_hb_delegation() {
    // Step-count refusals by name through the public API, and the
    // HB-delegation identity: `periodic_ac` must reproduce
    // `periodic_ac_with_trajectory(.., Hb)` exactly (same trajectory,
    // same coefficients, same solves).
    let circuit = diode_detector(None, None);
    let started = Instant::now();
    let via_default = circuit
        .periodic_ac(&pac_options(5), AccuracyMode::Liberal)
        .unwrap();
    let via_explicit = circuit
        .periodic_ac_with_trajectory(&pac_options(5), PacTrajectory::Hb, AccuracyMode::Liberal)
        .unwrap();
    println!(
        "delegation: default t={:e}s samples {} vs explicit {}, values equal={}",
        started.elapsed().as_secs_f64(),
        via_default.samples_per_period,
        via_explicit.samples_per_period,
        via_default.values == via_explicit.values
    );
    assert_eq!(via_default.values, via_explicit.values);
    assert_eq!(via_default.trajectory, PacTrajectory::Hb);

    // Below the Nyquist floor for H=5 (floor 4*5+1 = 21).
    let error = circuit
        .periodic_ac_with_trajectory(
            &pac_options(5),
            PacTrajectory::Pss {
                steps_per_period: 20,
            },
            AccuracyMode::Moderate,
        )
        .expect_err("below-Nyquist step count refused");
    println!("steps=20 rejection (expected): {error}");
    assert!(error.0.contains("steps_per_period 20"), "{error}");
    assert!(error.0.contains("below the minimum"), "{error}");

    // Above the measured-cost cap.
    let error = circuit
        .periodic_ac_with_trajectory(
            &pac_options(5),
            PacTrajectory::Pss {
                steps_per_period: 20_001,
            },
            AccuracyMode::Moderate,
        )
        .expect_err("over-cap step count refused");
    println!("steps=20001 rejection (expected): {error}");
    assert!(error.0.contains("exceeds the cap"), "{error}");
}

#[test]
fn pxf_pss_trajectory_matches_pac() {
    // PXF shares the PSS trajectory helper: a one-probe PXF run about
    // the pulse PSS trajectory must reproduce the PAC sidebands at
    // the same trajectory (identical block systems; the two runs
    // recompute the deterministic PSS trajectory independently, so
    // agreement is asserted at rounding scale relative to the
    // carrier magnitude, derived from the LU/DFT roundoff pattern:
    // 1e-9 relative is orders above the measured identity diff and
    // orders below any trajectory difference).
    let circuit = diode_detector(None, Some(0.0));
    let pac = circuit
        .periodic_ac_with_trajectory(
            &pac_options(5),
            PacTrajectory::Pss {
                steps_per_period: 2_000,
            },
            AccuracyMode::Moderate,
        )
        .unwrap();
    let pxf_options = PxfOptions {
        period: PERIOD,
        harmonics: 5,
        input_sources: vec!["IPROBE".to_string()],
        input_frequencies: vec![F_IN],
    };
    let started = Instant::now();
    let pxf = circuit
        .periodic_pxf_with_trajectory(
            &pxf_options,
            PacTrajectory::Pss {
                steps_per_period: 2_000,
            },
            AccuracyMode::Moderate,
        )
        .unwrap();
    let elapsed = started.elapsed().as_secs_f64();
    println!(
        "PXF-PSS t={elapsed:e}s samples={} residual={:e} pss_evals={} phase={:e} \
         traj={:?}",
        pxf.samples_per_period,
        pxf.residual_ratio,
        pxf.pss_period_evaluations,
        pxf.trajectory_phase_time,
        pxf.trajectory
    );
    assert_eq!(pxf.samples_per_period, pac.samples_per_period);
    assert_eq!(pxf.trajectory, pac.trajectory);
    let carrier = pac.value_at(0, 0, "out").unwrap().magnitude();
    let mut worst_rel = 0.0f64;
    for k in -5i32..=5 {
        let a = pac.value_at(0, k, "out").unwrap();
        let b = pxf.value_at(0, 0, k, "out").unwrap();
        let rel = (a - b).magnitude() / carrier;
        worst_rel = worst_rel.max(rel);
        println!(
            "PXFvsPAC k={k}: pac={a:?} pxf={b:?} diff={:e} rel_to_carrier={rel:e}",
            (a - b).magnitude()
        );
    }
    println!("PXFvsPAC worst rel = {worst_rel:e} (band 1e-9)");
    assert!(worst_rel <= 1e-9, "worst rel {worst_rel:e}");
}
