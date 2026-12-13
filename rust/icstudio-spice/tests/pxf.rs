//! PXF phase-0 spike gates X1-X4 (see `src/pac.rs` module docs
//! for the formulation and the honest reuse/cost statement).
//! Every gate prints its measured values; bands are derived
//! in-test at the assertion, mirroring `tests/pac.rs`.
//!
//! X1: on a linear RC circuit, each PXF probe column equals an
//! independent single-probe PAC run (same matrices/RHS).
//! X2: a biased diode detector's two probe columns (voltage and
//! current probes) against Richardson-extrapolated
//! transient+DFT references, S2-style derived band per probe.
//! X3: work-cap accounting and named rejections through the
//! public API (the admitted block-882 boundary is pinned at
//! `validate` in `src/pac.rs`, where the cap arithmetic is
//! visible without running a block-882 HB).
//! X4: whole-run timing split (HB trajectory vs one/two-probe
//! PXF) with the extrapolated cap cost printed; the direct
//! assembly-vs-`solve_complex` split is the unit timing gate in
//! `src/pac.rs`. Debug-build numbers throughout, labelled.

use std::time::Instant;

use icstudio_spice::{
    AccuracyMode, Circuit, Complex, DiodeModel, HbOptions, PacOptions, PxfOptions, Waveform,
};

/// LTI RC fixture: LO sine source `VLO` at 1 kHz, a distinct
/// zero-DC voltage probe `VPROBE` in series between the LO node
/// and the network input, an RC ladder (`R1 -> out`,
/// `C1 out->gnd`, `R2 -> mid`, `C2 mid->gnd`), and a distinct
/// zero-DC current probe `IPROBE` at `out`. Both probes are
/// present (at zero stored value) in every run, so PXF and the
/// single-probe PAC runs linearize about the identical circuit.
fn lti_two_probe() -> (Circuit, f64) {
    let period = 1.0e-3;
    let mut circuit = Circuit::new();
    let lo = circuit.node("lo");
    let input = circuit.node("in");
    let out = circuit.node("out");
    let mid = circuit.node("mid");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "VLO",
        lo,
        ground,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 1.0,
            frequency: 1.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.voltage_source("VPROBE", lo, input, 0.0);
    circuit.resistor("R1", input, out, 1_000.0);
    circuit.capacitor("C1", out, ground, 1.0e-7);
    circuit.resistor("R2", out, mid, 1_000.0);
    circuit.capacitor("C2", mid, ground, 1.0e-6);
    circuit.current_source("IPROBE", out, ground, 0.0);
    (circuit, period)
}

fn pxf_options(period: f64, harmonics: usize, sources: &[&str], frequencies: &[f64]) -> PxfOptions {
    PxfOptions {
        period,
        harmonics,
        input_sources: sources.iter().map(|s| s.to_string()).collect(),
        input_frequencies: frequencies.to_vec(),
    }
}

fn pac_options(period: f64, harmonics: usize, source: &str, frequencies: &[f64]) -> PacOptions {
    PacOptions {
        period,
        harmonics,
        input_source: source.to_string(),
        input_frequencies: frequencies.to_vec(),
    }
}

#[test]
fn x1_lti_multi_probe_columns_equal_independent_pac_runs() {
    // X1: PXF probe columns == independent PAC runs, all
    // sidebands/frequencies/nodes. The matrices and RHS blocks
    // are identical by construction (same circuit, same shared
    // trajectory/coefficients, same `driven_rhs` blocks), and
    // both paths call the same deterministic `solve_complex`,
    // so the expected agreement is exact up to rounding:
    // band 1e-12 relative to each probe/frequency carrier scale
    // (the S1 machine-zero sideband band), with the printed
    // worst differences recording the actual landing.
    //
    // Superposition spot-check: NOT constructible here and
    // skipped per the spike brief — `periodic_ac` drives
    // exactly one named source with a unit phasor, so there is
    // no combined-two-probe PAC reference to compare a summed
    // PXF column against. Linearity itself is already pinned
    // structurally: every column solves the same linear block
    // system with its own RHS block.
    const BAND: f64 = 1.0e-12;
    let frequencies = [300.0, 1_700.0];
    let sources = ["VPROBE", "IPROBE"];
    let (circuit, period) = lti_two_probe();
    let pxf = circuit
        .periodic_pxf(
            &pxf_options(period, 5, &sources, &frequencies),
            AccuracyMode::Conservative,
        )
        .unwrap();
    println!(
        "X1 PXF: probes={:?} residual={:e} tail={:e} hb_newton={} \
         hb_residual={:e} hb_tail={:e} samples={}",
        pxf.input_sources,
        pxf.residual_ratio,
        pxf.tail_ratio,
        pxf.hb_newton_iterations,
        pxf.hb_residual_ratio,
        pxf.hb_tail_ratio,
        pxf.samples_per_period
    );
    assert!(pxf.residual_ratio <= 1.0, "{pxf:?}");
    assert_eq!(pxf.input_sources, sources);
    assert_eq!(pxf.values.len(), 2, "one column per probe");
    assert!(pxf.values.iter().all(|per_probe| per_probe.len() == 2));
    assert_eq!(
        pxf.sideband_offsets,
        vec![-5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5]
    );

    let mut worst_rel = 0.0f64;
    let mut worst_abs = 0.0f64;
    let mut worst_nonzero_rel = 0.0f64;
    for (probe_index, source) in sources.iter().enumerate() {
        let pac = circuit
            .periodic_ac(
                &pac_options(period, 5, source, &frequencies),
                AccuracyMode::Conservative,
            )
            .unwrap();
        // Trajectory-once observable: the single PXF HB run
        // reports the same Newton count the independent PAC
        // run reports for its own (identical) HB solve.
        println!(
            "X1 probe {source}: pac hb_newton={} pxf hb_newton={} \
             (pac residual={:e}, pxf max residual={:e})",
            pac.hb_newton_iterations,
            pxf.hb_newton_iterations,
            pac.residual_ratio,
            pxf.residual_ratio
        );
        assert_eq!(
            pac.hb_newton_iterations, pxf.hb_newton_iterations,
            "probe {source}: PXF trajectory must be the PAC trajectory"
        );
        assert_eq!(pac.hb_residual_ratio, pxf.hb_residual_ratio);
        for (f_index, frequency) in frequencies.iter().enumerate() {
            let scale = pxf
                .sideband_offsets
                .iter()
                .map(|&k| {
                    pxf.nodes
                        .iter()
                        .map(|node| {
                            pxf.value_at(probe_index, f_index, k, node)
                                .unwrap()
                                .magnitude()
                        })
                        .fold(0.0, f64::max)
                })
                .fold(0.0, f64::max);
            println!("X1 {source} f={frequency}: carrier scale = {scale:e}");
            assert!(scale > 0.0, "probe transfer suspiciously zero");
            for node in &pxf.nodes {
                for &k in &pxf.sideband_offsets {
                    let pxf_value = pxf.value_at(probe_index, f_index, k, node).unwrap();
                    let pac_value = pac.value_at(f_index, k, node).unwrap();
                    let diff = (pxf_value - pac_value).magnitude();
                    worst_abs = worst_abs.max(diff);
                    worst_rel = worst_rel.max(diff / scale);
                    if k != 0 {
                        worst_nonzero_rel = worst_nonzero_rel.max(diff / scale);
                    }
                }
            }
        }
    }
    println!(
        "X1 summary: worst |PXF-PAC| abs = {worst_abs:e}, rel to carrier scale = \
         {worst_rel:e} (band {BAND:e}); worst nonzero-k rel = {worst_nonzero_rel:e}; \
         superposition reference skipped (single-probe PAC API, see test comment)"
    );
    assert!(
        worst_rel <= BAND,
        "PXF/PAC mismatch {worst_rel:e} rel over band {BAND:e} (abs {worst_abs:e})"
    );
    assert!(
        worst_nonzero_rel <= BAND,
        "LTI nonzero sidebands should be machine-zero rel, got {worst_nonzero_rel:e}"
    );
}

/// Biased diode detector (the `tests/pac.rs` S2 shape) with BOTH
/// probes present: a voltage probe `VPROBE` in series between
/// the LO node `in` and the detector input node `in2`, and a
/// current probe `IPROBE` at the output node. `Some(amplitude)`
/// replaces that probe's zero DC value with a sine waveform at
/// `9/8 * f0` (transient references only).
fn diode_two_probe(v_amplitude: Option<f64>, i_amplitude: Option<f64>) -> (Circuit, f64) {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let input2 = circuit.node("in2");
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
    match v_amplitude {
        Some(amplitude) => {
            circuit.voltage_waveform(
                "VPROBE",
                input,
                input2,
                Waveform::Sine {
                    offset: 0.0,
                    amplitude,
                    frequency: 1_125.0,
                    delay: 0.0,
                    damping: 0.0,
                },
            );
        }
        None => {
            circuit.voltage_source("VPROBE", input, input2, 0.0);
        }
    }
    circuit.resistor("R1", input2, output, 1_000.0);
    circuit.diode("D1", output, ground, DiodeModel::default());
    circuit.resistor("R2", output, ground, 1_000.0);
    circuit.capacitor("C1", output, ground, 1.0e-7);
    match i_amplitude {
        Some(amplitude) => {
            circuit.current_waveform(
                "IPROBE",
                output,
                ground,
                Waveform::Sine {
                    offset: 0.0,
                    amplitude,
                    frequency: 1_125.0,
                    delay: 0.0,
                    damping: 0.0,
                },
            );
        }
        None => {
            circuit.current_source("IPROBE", output, ground, 0.0);
        }
    }
    (circuit, 1.0e-3)
}

/// Transient+DFT sideband reference, normalised per unit probe
/// phasor (mirrors `tests/pac.rs` `tran_sidebands`). A sine
/// probe waveform (voltage or current) of amplitude `amplitude`
/// at `f_in` has phasor `-j * amplitude` under the `e^{jwt}`
/// convention, for either probe kind.
#[allow(clippy::too_many_arguments)]
fn tran_sidebands(
    circuit: &Circuit,
    period: f64,
    steps_per_period: usize,
    settle_periods: usize,
    window_periods: usize,
    amplitude: f64,
    f_in: f64,
    harmonics: usize,
    node: &str,
) -> Vec<Complex> {
    let h = period / steps_per_period as f64;
    let stop = (settle_periods + window_periods) as f64 * period;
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
    let f0 = 1.0 / period;
    let probe_phasor = Complex::new(0.0, -amplitude);
    let mut estimates = Vec::with_capacity(2 * harmonics + 1);
    for k in -(harmonics as i64)..=(harmonics as i64) {
        let nu = f_in + k as f64 * f0;
        assert!(nu != 0.0, "DC sideband in tran reference");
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

#[test]
fn x2_diode_two_probe_columns_match_extrapolated_transient() {
    // X2: PXF sidebands per probe vs the transient+Richardson
    // reference, S2-style derived band per (probe, k in -2..=2):
    // B_k = u_k + d_k + lin_k with u_k = |X_{h/2} - X_h| the
    // conservative Richardson uncertainty, d_k = |PXF_H5 -
    // PXF_H10| the measured truncation change, and lin_k =
    // |X_{h/2}(A) - X_{h/2}(A/2)| the measured finite-amplitude
    // (halving) effect. Both H=5 and H=10 PXF results must land
    // inside B_k, the halving effect must not exceed u_k, and
    // the achieved H=10 error must meet the S2 usefulness
    // threshold max(band_max, 2% of largest compared sideband).
    //
    // Amplitudes: current probe A = 1e-6 A (S2's certified
    // choice, ~0.4 mV at the output against the ~25 mV diode
    // thermal voltage); voltage probe A = 1e-3 V, giving a
    // comparable sub-mV output swing through the detector's
    // input transfer. Each probe's halving check certifies its
    // own amplitude. PXF runs at Liberal, as S2 (the detector
    // HB spectrum does not pass Moderate's tail gate, recorded
    // in tests/pac.rs). The other probe sits at zero in every
    // transient circuit, so both references share the PXF
    // trajectory's circuit.
    let f_in = 1_125.0_f64;
    let (pac_circuit, period) = diode_two_probe(None, None);
    let sources = ["VPROBE", "IPROBE"];
    let pxf5 = pac_circuit
        .periodic_pxf(
            &pxf_options(period, 5, &sources, &[f_in]),
            AccuracyMode::Liberal,
        )
        .unwrap();
    let pxf10 = pac_circuit
        .periodic_pxf(
            &pxf_options(period, 10, &sources, &[f_in]),
            AccuracyMode::Liberal,
        )
        .unwrap();
    for (label, sol) in [("H=5", &pxf5), ("H=10", &pxf10)] {
        println!(
            "X2 PXF {label}: residual={:e} tail={:e} hb_newton={} \
             hb_residual={:e} hb_tail={:e}",
            sol.residual_ratio,
            sol.tail_ratio,
            sol.hb_newton_iterations,
            sol.hb_residual_ratio,
            sol.hb_tail_ratio
        );
        assert!(sol.residual_ratio <= 1.0);
    }
    // (H=5 and H=10 HB Newton counts legitimately differ — the
    // continuation stages differ — so they are printed above,
    // not asserted equal.)

    // (probe name, amplitude, is_voltage_probe)
    let probe_cases: [(&str, f64, bool); 2] = [("VPROBE", 1.0e-3, true), ("IPROBE", 1.0e-6, false)];
    for (probe_index, (probe_name, amplitude, is_voltage)) in probe_cases.iter().enumerate() {
        let build = |amp: f64| {
            if *is_voltage {
                diode_two_probe(Some(amp), None).0
            } else {
                diode_two_probe(None, Some(amp)).0
            }
        };
        let tran_circuit = build(*amplitude);
        let est_h = tran_sidebands(
            &tran_circuit,
            period,
            2_000,
            8,
            8,
            *amplitude,
            f_in,
            5,
            "out",
        );
        let est_h2 = tran_sidebands(
            &tran_circuit,
            period,
            4_000,
            8,
            8,
            *amplitude,
            f_in,
            5,
            "out",
        );
        let half_circuit = build(*amplitude / 2.0);
        let est_half_h2 = tran_sidebands(
            &half_circuit,
            period,
            4_000,
            8,
            8,
            *amplitude / 2.0,
            f_in,
            5,
            "out",
        );

        let mut largest_ref = 0.0f64;
        let mut band_max = 0.0f64;
        let mut achieved10_max = 0.0f64;
        let mut achieved5_max = 0.0f64;
        let mut hdiff_max = 0.0f64;
        for k in -5i64..=5 {
            let index = (k + 5) as usize;
            let extrapolated = est_h2[index] * Complex::real(2.0) - est_h[index];
            let uncertainty = (est_h2[index] - est_h[index]).magnitude();
            let linearity = (est_half_h2[index] - est_h2[index]).magnitude();
            let pxf_10 = pxf10.value_at(probe_index, 0, k as i32, "out").unwrap();
            let pxf_5 = pxf5.value_at(probe_index, 0, k as i32, "out").unwrap();
            let err10 = (pxf_10 - extrapolated).magnitude();
            let err5 = (pxf_5 - extrapolated).magnitude();
            let hdiff = (pxf_5 - pxf_10).magnitude();
            println!(
                "X2 {probe_name} k={k}: ref={extrapolated:?} |ref|={:e} u_rich={uncertainty:e} \
                 lin_half={linearity:e} pxf10_err={err10:e} pxf5_err={err5:e} h5-h10={hdiff:e}",
                extrapolated.magnitude()
            );
            if (-2..=2).contains(&k) {
                let band = uncertainty + hdiff + linearity;
                largest_ref = largest_ref.max(extrapolated.magnitude());
                band_max = band_max.max(band);
                achieved10_max = achieved10_max.max(err10);
                achieved5_max = achieved5_max.max(err5);
                hdiff_max = hdiff_max.max(hdiff);
                assert!(
                    linearity <= uncertainty,
                    "{probe_name} k={k}: finite-amplitude (halving) effect {linearity:e} \
                     over Richardson uncertainty {uncertainty:e}"
                );
                assert!(
                    err10 <= band,
                    "{probe_name} k={k}: PXF H=10 error {err10:e} over derived band \
                     {band:e} (u={uncertainty:e} + hdiff={hdiff:e} + lin={linearity:e})"
                );
                assert!(
                    err5 <= band,
                    "{probe_name} k={k}: PXF H=5 error {err5:e} over derived band {band:e}"
                );
            }
        }
        let useful_threshold = band_max.max(0.02 * largest_ref);
        println!(
            "X2 {probe_name} summary: largest |ref| (k=-2..2) = {largest_ref:e}; \
             derived band max = {band_max:e}; achieved H=10 max err = {achieved10_max:e}; \
             achieved H=5 max err = {achieved5_max:e}; H5-H10 max diff = {hdiff_max:e} \
             ({:e} of largest); useful threshold = max(band, 2%largest) = {useful_threshold:e}",
            hdiff_max / largest_ref
        );
        assert!(
            achieved10_max <= useful_threshold,
            "{probe_name}: X2 achieved H=10 error {achieved10_max:e} over useful \
             threshold {useful_threshold:e}"
        );
        assert!(
            hdiff_max <= band_max,
            "{probe_name}: H5-H10 diff {hdiff_max:e} outside X2 band max {band_max:e}"
        );
    }
}

#[test]
fn x3_work_cap_and_probe_rejections_via_public_api() {
    // X3 (public half): the total-work refusal at block 882 is
    // returned before any HB work (validation runs first), so
    // pinning it here is cheap; the admitted side of the
    // boundary (1 probe x 2 points, 2 probes x 1 point at
    // 882^3) is pinned at `validate` in src/pac.rs because
    // running it would need a block-882 HB (see the unit gate).
    // Arithmetic: 882^3 = 686128968; 2 probes x 2 points =
    // 2744515872 > 2000000000 budget.
    let mut big = Circuit::new();
    let input = big.node("in");
    let ground = big.ground();
    big.voltage_waveform(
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
    // 41 non-ground nodes + 1 voltage branch = 42 unknowns.
    for i in 0..40 {
        let node = big.node(&format!("n{i}"));
        big.resistor(&format!("R{i}"), node, ground, 1_000.0);
    }
    let error = big
        .periodic_pxf(
            &pxf_options(1.0e-3, 10, &["P1", "P2"], &[900.0, 900.0]),
            AccuracyMode::Moderate,
        )
        .expect_err("2 probes x 2 points at block 882 must be refused");
    let message = error.to_string();
    println!("X3 block-882 total-work refusal: {message}");
    assert!(message.contains("work estimate 2744515872"), "{message}");
    assert!(
        message.contains("2 probes x 2 points x block 882^3"),
        "{message}"
    );
    assert!(message.contains("2000000000"), "{message}");

    // Named probe-list and frequency rejections on the small
    // fixture (all refused before any HB run).
    let (circuit, period) = lti_two_probe();
    let cases: Vec<(PxfOptions, &str, &str)> = vec![
        (
            pxf_options(period, 5, &[], &[300.0]),
            "at least one probe",
            "empty probe list",
        ),
        (
            pxf_options(period, 5, &["VPROBE", "VPROBE"], &[300.0]),
            "duplicate probe 'VPROBE'",
            "duplicate probe",
        ),
        (
            pxf_options(period, 5, &["VPROBE", " "], &[300.0]),
            "input_sources[1]",
            "blank probe entry",
        ),
        (
            pxf_options(
                period,
                5,
                &["P0", "P1", "P2", "P3", "P4", "P5", "P6", "P7", "P8"],
                &[300.0],
            ),
            "exceeds the cap 8",
            "9 probes over the probe cap",
        ),
        (
            pxf_options(period, 5, &["NOPE"], &[300.0]),
            "input_sources entry 'NOPE'",
            "unknown probe source",
        ),
        (
            pxf_options(period, 5, &["VPROBE"], &[2_000.0]),
            "crosses DC",
            "DC-crossing frequency",
        ),
    ];
    for (options, needle, label) in cases {
        let error = circuit
            .periodic_pxf(&options, AccuracyMode::Moderate)
            .expect_err("case must be rejected");
        let message = error.to_string();
        println!("X3 {label} rejection: {message}");
        assert!(message.contains(needle), "{label}: {message}");
    }
    // The unknown-source refusal lists the available sources
    // (mirrors PAC's named error).
    let error = circuit
        .periodic_pxf(
            &pxf_options(period, 5, &["NOPE"], &[300.0]),
            AccuracyMode::Moderate,
        )
        .expect_err("unknown probe must be rejected");
    let message = error.to_string();
    assert!(
        message.contains("VPROBE") && message.contains("IPROBE"),
        "{message}"
    );
    println!(
        "X3 arithmetic: 882^3=686128968; 1x2=1372257936 (admitted, unit gate); \
              2x2=2744515872 (refused above); budget=2000000000"
    );
}

#[test]
fn x4_timing_split_and_cap_extrapolation_printed() {
    // X4 (public half): whole-run wall times (debug build) for
    // HB alone, single-probe PAC, 1-probe PXF and 2-probe PXF
    // on the diode two-probe fixture at H=5 (n = 5 unknowns:
    // in/in2/out + V1/VPROBE branches; block = 55). The
    // 2-probe minus 1-probe median difference is the measured
    // marginal cost of one extra probe column under the chosen
    // strategy (re-assemble + re-solve + residual check; the
    // trajectory is shared). Assembly alone is bounded above
    // by that marginal cost, and its direct split against
    // `solve_complex` is measured in the src/pac.rs unit gate
    // (assembly ~0.5% of a whole H=10 PAC run there).
    //
    // Extrapolation arithmetic (printed; order estimate like
    // S5): work rate = block^3 / marginal seconds; the 2.0e9
    // total-work budget therefore allows ~budget/rate seconds
    // of marginal point work in this debug build, and at the
    // 900 block cap the budget admits floor(2e9 / 900^3) = 2
    // point-solves in total across all probes/frequencies.
    let (circuit, period) = diode_two_probe(None, None);
    let harmonics = 5usize;
    let block = 55.0f64; // (2*5+1) * 5 unknowns, see comment above
    let hb_options = HbOptions {
        period,
        harmonics,
        ..HbOptions::default()
    };
    let time_run = |run: &mut dyn FnMut()| -> (f64, f64) {
        let repeats = 9usize;
        let mut times: Vec<f64> = Vec::with_capacity(repeats);
        for _ in 0..repeats {
            let started = Instant::now();
            run();
            times.push(started.elapsed().as_secs_f64());
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (times[0], times[times.len() / 2])
    };
    let (hb_min, hb_med) = time_run(&mut || {
        circuit
            .harmonic_balance(&hb_options, AccuracyMode::Liberal)
            .unwrap();
    });
    let (pac_min, pac_med) = time_run(&mut || {
        circuit
            .periodic_ac(
                &pac_options(period, harmonics, "IPROBE", &[1_125.0]),
                AccuracyMode::Liberal,
            )
            .unwrap();
    });
    let (pxf1_min, pxf1_med) = time_run(&mut || {
        circuit
            .periodic_pxf(
                &pxf_options(period, harmonics, &["IPROBE"], &[1_125.0]),
                AccuracyMode::Liberal,
            )
            .unwrap();
    });
    let (pxf2_min, pxf2_med) = time_run(&mut || {
        circuit
            .periodic_pxf(
                &pxf_options(period, harmonics, &["IPROBE", "VPROBE"], &[1_125.0]),
                AccuracyMode::Liberal,
            )
            .unwrap();
    });
    println!(
        "X4 whole-run (debug): HB min={hb_min:e}s median={hb_med:e}s; \
         PAC1 min={pac_min:e}s median={pac_med:e}s; \
         PXF1 min={pxf1_min:e}s median={pxf1_med:e}s; \
         PXF2 min={pxf2_min:e}s median={pxf2_med:e}s (block {block})"
    );
    let marginal = pxf2_med - pxf1_med;
    let traj_share = hb_med / pxf2_med;
    println!(
        "X4 split: marginal cost of 2nd probe column (median PXF2-PXF1) = {marginal:e}s \
         (assembly+solve+residual for one column; assembly <= marginal); \
         HB trajectory share of PXF2 = {traj_share:.3}; \
         trajectory+conversion+assembly overhead of PXF1 over HB = {:e}s",
        pxf1_med - hb_med
    );
    // Work-rate / cap extrapolation from the marginal column cost.
    if marginal > 0.0 {
        let rate = block.powi(3) / marginal;
        let budget_seconds = 2.0e9 / rate;
        println!(
            "X4 cap extrapolation (debug, order estimate): marginal rate = {rate:e} \
             block^3-units/s; 2.0e9 total-work budget ~= {budget_seconds:.3}s of \
             marginal point work; point-solves admitted at block 900 under the \
             budget = {:.2} (floor 2 probes x points total)",
            2.0e9_f64 / 900.0_f64.powi(3)
        );
        assert!(budget_seconds.is_finite() && budget_seconds > 0.0);
    } else {
        println!(
            "X4 cap extrapolation: marginal median non-positive ({marginal:e}s); \
                  timing noise at this fixture dominates the marginal column — \
                  see the direct unit split in src/pac.rs"
        );
    }
    for (label, value) in [
        ("hb_min", hb_min),
        ("pac_min", pac_min),
        ("pxf1_min", pxf1_min),
        ("pxf2_min", pxf2_min),
    ] {
        assert!(
            value.is_finite() && value > 0.0 && value < 2.0,
            "{label} = {value:e}s outside sanity bounds"
        );
    }
    assert!(
        pxf1_med.is_finite() && hb_med.is_finite() && pxf2_med.is_finite(),
        "medians must be finite"
    );
}
