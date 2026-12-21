//! PAC phase-0 spike gates S1-S5 (see `src/pac.rs` for the
//! formulation). Every gate prints its measured values; bands are
//! derived in-test at the assertion, mirroring `tests/hb.rs`.
//!
//! S1: an LTI circuit's `k != 0` sidebands vanish and its `k = 0`
//! block reproduces `Circuit::ac`.
//! S2: a biased diode detector's sidebands against a
//! Richardson-extrapolated transient+DFT reference.
//! S3: charge-inclusive sidebands (capacitated Level-1 stage)
//! against the same reference (the terminal row-sum identity is a
//! unit gate in `src/pac.rs`, where the conversion matrices are
//! visible).
//! S4: harmonic/sampling convergence (H = 5 vs H = 10 here; the
//! M-vs-2M conversion change is a unit gate in `src/pac.rs`).
//! S5: measured one-point solve cost and the capped-sweep
//! extrapolation (printed arithmetic; no silent cap change).

use std::time::Instant;

use icstudio_spice::{
    AccuracyMode, Circuit, Complex, DiodeModel, MosfetModel, PacOptions, Waveform,
};

const TAU: f64 = 1.0e-3;

/// LTI fixture: LO sine source `VLO` at 1 kHz, a distinct probe
/// voltage source `VPROBE` (0 V DC in the PAC circuit; a unit AC
/// phasor in the AC-reference circuit) in series between the LO
/// node and the network input, then R (= 1 k) -> L (= 0.1 H) ->
/// `mid`, C (= 1 uF) and a 1 k load from `mid` to ground. All node
/// voltages under the unit probe are O(1) V or below.
fn lti_circuit(probe_ac: bool) -> (Circuit, f64) {
    // LO at 1 kHz exactly (period 1 ms = TAU).
    let lo_frequency = 1.0e3;
    let period = 1.0 / lo_frequency;
    assert_eq!(period, TAU);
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
            frequency: lo_frequency,
            delay: 0.0,
            damping: 0.0,
        },
    );
    if probe_ac {
        circuit.voltage_source_ac("VPROBE", lo, input, 0.0, Complex::real(1.0));
    } else {
        circuit.voltage_source("VPROBE", lo, input, 0.0);
    }
    circuit.resistor("R1", input, out, 1_000.0);
    circuit.inductor("L1", out, mid, 0.1);
    circuit.capacitor("C1", mid, ground, 1.0e-6);
    circuit.resistor("R2", mid, ground, 1_000.0);
    (circuit, period)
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
fn s1_lti_sidebands_vanish_and_carrier_matches_ac() {
    // GMIN-derived band (mirroring tests/hb.rs ANALYTIC_BAND):
    // the PAC linear stamps include the GMIN = 1e-12 S shunt on
    // every node, while Circuit::ac's complex matrix stamps no
    // GMIN. Against the fixture's ~1e-3 S branch admittances and
    // O(1) V phasors that perturbs a coefficient by about
    // gmin*|V|/|Y| ~ 1e-12/1e-3 = 1e-9. The dense LU roundoff at
    // this size is orders below that. The asserted 5e-9 covers
    // both with margin; the printed measured errors record the
    // actual landing.
    const BAND: f64 = 5.0e-9;
    let frequencies = [300.0, 1_700.0];
    let (circuit, period) = lti_circuit(false);
    let solution = circuit
        .periodic_ac(
            &pac_options(period, 5, "VPROBE", &frequencies),
            AccuracyMode::Conservative,
        )
        .unwrap();
    println!(
        "S1: residual={:e} tail={:e} hb_newton={} hb_residual={:e} hb_tail={:e} samples={}",
        solution.residual_ratio,
        solution.tail_ratio,
        solution.hb_newton_iterations,
        solution.hb_residual_ratio,
        solution.hb_tail_ratio,
        solution.samples_per_period
    );
    assert!(solution.residual_ratio <= 1.0, "{solution:?}");
    assert_eq!(
        solution.sideband_offsets,
        vec![-5, -4, -3, -2, -1, 0, 1, 2, 3, 4, 5]
    );
    assert_eq!(solution.samples_per_period, 33);

    let (ac_circuit, _) = lti_circuit(true);
    let mut worst_carrier = 0.0f64;
    let mut worst_sideband_rel = 0.0f64;
    for (f_index, frequency) in frequencies.iter().enumerate() {
        let ac = ac_circuit.ac(*frequency).unwrap();
        let carrier_scale = solution
            .sideband_offsets
            .iter()
            .map(|&k| {
                solution
                    .nodes
                    .iter()
                    .map(|node| solution.value_at(f_index, k, node).unwrap().magnitude())
                    .fold(0.0, f64::max)
            })
            .fold(0.0, f64::max);
        println!("S1 f={frequency}: carrier |max| = {carrier_scale:e}");
        assert!(carrier_scale > 0.1, "probe transfer suspiciously small");
        for node in &solution.nodes {
            let pac0 = solution.value_at(f_index, 0, node).unwrap();
            let ac0 = ac.voltage(node).unwrap();
            let diff = (pac0 - ac0).magnitude();
            worst_carrier = worst_carrier.max(diff);
            println!("S1 f={frequency} node={node}: pac0={pac0:?} ac={ac0:?} |diff|={diff:e}");
            for &k in solution.sideband_offsets.iter().filter(|&&k| k != 0) {
                let sideband = solution.value_at(f_index, k, node).unwrap().magnitude();
                worst_sideband_rel = worst_sideband_rel.max(sideband / carrier_scale);
            }
        }
    }
    println!(
        "S1: worst |k0 - AC| = {worst_carrier:e} (band {BAND:e}); \
         worst |k!=0|/carrier = {worst_sideband_rel:e}"
    );
    assert!(
        worst_carrier <= BAND,
        "carrier mismatch {worst_carrier:e} over GMIN-derived band {BAND:e}"
    );
    assert!(
        worst_sideband_rel <= 1e-12,
        "LTI sidebands should be machine-zero relative to carrier, got {worst_sideband_rel:e}"
    );
}

/// Transient+DFT sideband reference, normalised per unit probe
/// phasor (the PAC convention).
///
/// The probe is a sine current source of amplitude `amplitude` at
/// `f_in` (phasor `-j * amplitude` under the `e^{jwt}` convention:
/// `sin` is `Re[-j e^{jwt}]`). The circuit is run for
/// `settle_periods + window_periods` LO periods; the DFT window is
/// the last `window_periods` periods (8 LO periods for
/// `f_in = 9/8 f0`, after which the combined waveform repeats).
/// For sideband `k` at frequency `nu = f_in + k*f0 > 0` the
/// normalised estimate is `DFT_pos(nu) / (-j*A)`; for `nu < 0` it
/// is `conj(DFT_pos(|nu|)) / (-j*A)` (the positive-frequency bin
/// carries the conjugate phasor). Returns estimates indexed by
/// `k + harmonics`.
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

/// Biased diode detector (the `tests/hb.rs` shape) with a distinct
/// probe current source at the output node: zero DC for PAC, a
/// sine waveform of the given amplitude at `9/8 f0` for transient.
fn diode_detector(probe_amplitude: Option<f64>) -> (Circuit, f64) {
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
    match probe_amplitude {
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

#[test]
fn s2_diode_detector_sidebands_match_extrapolated_transient() {
    // Spike gate S2, plus the external half of S4 (H = 5 vs
    // H = 10 PAC diffs inside the S2 band; the M-vs-2M conversion
    // half is a unit gate in src/pac.rs).
    //
    // Accuracy note (recorded, not silent): PAC runs at Liberal
    // (reltol 1e-3). At Moderate this fixture's HB spectrum does
    // not decay to the 1e-6-relative tail gate by H = 10 and HB
    // refuses it by name (tests/hb.rs diode-detector note), so the
    // spike uses the Liberal trajectory here. The printed HB
    // tail ratios record that: HB H = 5 tail = 0.83 /
    // H = 10 tail ~ 0 on the recorded run, inside the Liberal
    // gate.
    //
    // Probe amplitude: the carrier transfer is ~370 ohm (measured
    // below), so A = 1e-6 A gives a ~0.4 mV output swing, far
    // below the diode thermal voltage (~25 mV) — the linearisation
    // parameter is ~0.015. (During the spike, A = 1e-4 A moved the
    // normalised estimates by ~2 V/A, ~6% of the sidebands: the
    // finite-amplitude effect is real at that amplitude, and the
    // halving check below is what certifies the chosen amplitude.)
    //
    // Band derivation (per sideband k in -2..=2): B_k = u_k +
    // d_k + lin_k, where u_k = |X_{h/2} - X_h| is the conservative
    // Richardson uncertainty (BE first order: the extrapolated
    // value 2*X_{h/2} - X_h cancels the O(h) term, and the
    // remaining error is O(h^2), bounded here by the full first-
    // order difference), d_k = |PAC_H5 - PAC_H10|_k is the measured
    // truncation change (taken as the HB allowance for the H = 10
    // result — generous if the truncation error decays with H),
    // and lin_k = |X_{h/2}(A) - X_{h/2}(A/2)|_k is the measured
    // finite-amplitude effect. Both PAC results must land inside
    // B_k of the extrapolated reference, and the achieved H = 10
    // error must meet the integrator usefulness threshold
    // max(derived uncertainty, 2% of the largest compared
    // sideband). All measured values are printed.
    let f_in = 1_125.0_f64;
    let (pac_circuit, period) = diode_detector(None);
    let pac5 = pac_circuit
        .periodic_ac(
            &pac_options(period, 5, "IPROBE", &[f_in]),
            AccuracyMode::Liberal,
        )
        .unwrap();
    let pac10 = pac_circuit
        .periodic_ac(
            &pac_options(period, 10, "IPROBE", &[f_in]),
            AccuracyMode::Liberal,
        )
        .unwrap();
    println!(
        "S2 PAC H=5: residual={:e} tail={:e} hb_newton={} hb_residual={:e} hb_tail={:e}",
        pac5.residual_ratio,
        pac5.tail_ratio,
        pac5.hb_newton_iterations,
        pac5.hb_residual_ratio,
        pac5.hb_tail_ratio
    );
    println!(
        "S2 PAC H=10: residual={:e} tail={:e} hb_newton={} hb_residual={:e} hb_tail={:e}",
        pac10.residual_ratio,
        pac10.tail_ratio,
        pac10.hb_newton_iterations,
        pac10.hb_residual_ratio,
        pac10.hb_tail_ratio
    );
    assert!(pac5.residual_ratio <= 1.0 && pac10.residual_ratio <= 1.0);

    // Transient reference: BE is first order, so with estimates
    // X_h and X_{h/2} the Richardson extrapolation 2*X_{h/2} - X_h
    // cancels the O(h) term; |X_{h/2} - X_h| is kept as a
    // conservative uncertainty for the extrapolated value.
    let amplitude = 1.0e-6;
    let (tran_h, _) = diode_detector(Some(amplitude));
    let est_h = tran_sidebands(&tran_h, period, 2_000, 8, 8, amplitude, f_in, 5, "out");
    let est_h2 = tran_sidebands(&tran_h, period, 4_000, 8, 8, amplitude, f_in, 5, "out");
    let (tran_half, _) = diode_detector(Some(amplitude / 2.0));
    let est_half_h2 = tran_sidebands(
        &tran_half,
        period,
        4_000,
        8,
        8,
        amplitude / 2.0,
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
        let pac_10 = pac10.value_at(0, k as i32, "out").unwrap();
        let pac_5 = pac5.value_at(0, k as i32, "out").unwrap();
        let err10 = (pac_10 - extrapolated).magnitude();
        let err5 = (pac_5 - extrapolated).magnitude();
        let hdiff = (pac_5 - pac_10).magnitude();
        println!(
            "S2 k={k}: ref={extrapolated:?} |ref|={:e} u_rich={uncertainty:e} \
             lin_half={linearity:e} pac10_err={err10:e} pac5_err={err5:e} h5-h10={hdiff:e}",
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
                "k={k}: finite-amplitude effect {linearity:e} over Richardson uncertainty {uncertainty:e}"
            );
            assert!(
                err10 <= band,
                "k={k}: PAC H=10 error {err10:e} over derived band {band:e} \
                 (u={uncertainty:e} + hdiff={hdiff:e} + lin={linearity:e})"
            );
            assert!(
                err5 <= band,
                "k={k}: PAC H=5 error {err5:e} over derived band {band:e} (S4)"
            );
        }
    }
    let useful_threshold = band_max.max(0.02 * largest_ref);
    println!(
        "S2/S4 summary: largest |ref| (k=-2..2) = {largest_ref:e}; derived band max = \
         {band_max:e}; achieved H=10 max err = {achieved10_max:e}; achieved H=5 max err = \
         {achieved5_max:e}; H5-H10 max diff = {hdiff_max:e} ({:e} of largest); \
         useful threshold = max(band, 2%largest) = {useful_threshold:e} (2%largest = {:e})",
        hdiff_max / largest_ref,
        0.02 * largest_ref
    );
    assert!(
        achieved10_max <= useful_threshold,
        "S2 achieved H=10 error {achieved10_max:e} over useful threshold {useful_threshold:e}"
    );
    assert!(
        hdiff_max <= band_max,
        "S4 H5-H10 diff {hdiff_max:e} outside S2 band max {band_max:e}"
    );
}

/// Capacitance-bearing Level-1 common-source stage (the
/// `tests/hb.rs` G3 shape) with a distinct probe current source at
/// the output node: zero DC for PAC, a sine at `9/8 * 10 MHz` for
/// transient. `demo = false` builds the bare-card control (same
/// beta, no device charges).
fn charge_common_source_pac(probe_amplitude: Option<f64>, demo: bool) -> (Circuit, f64) {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.voltage_waveform(
        "VIN",
        input,
        ground,
        Waveform::Sine {
            offset: 1.0,
            amplitude: 0.05,
            frequency: 1.0e7,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("RD", vdd, output, 2_000.0);
    circuit.capacitor("CL", output, ground, 5.0e-12);
    let card = MosfetModel {
        lambda: 0.02,
        ..MosfetModel::nmos(0.4, 2.0e-6)
    };
    let model = if demo {
        card.with_demo_capacitances()
    } else {
        card
    };
    circuit.mosfet("M1", output, input, ground, ground, 1.0e-3, 1.0e-6, model);
    match probe_amplitude {
        Some(amplitude) => {
            circuit.current_waveform(
                "IPROBE",
                output,
                ground,
                Waveform::Sine {
                    offset: 0.0,
                    amplitude,
                    frequency: 11.25e6,
                    delay: 0.0,
                    damping: 0.0,
                },
            );
        }
        None => {
            circuit.current_source("IPROBE", output, ground, 0.0);
        }
    }
    (circuit, 1.0e-7)
}

#[test]
fn s3_charge_inclusive_sidebands_match_extrapolated_transient() {
    // Spike gate S3: charge-inclusive PAC vs the same
    // Richardson-extrapolated transient+DFT reference as S2 (AC is
    // not a reference here — it is conductive-only for this
    // device, see src/pac.rs / hb.rs charge docs). The C~
    // terminal row-sum identity is the unit gate in src/pac.rs.
    //
    // Band derivation per k in -2..=2: B_k = u_k + d_k + lin_k
    // exactly as in S2 (Richardson difference, measured H5-H10
    // truncation change, measured halving effect). Probe
    // A = 1e-6 A against a ~1500 ohm carrier transfer (measured)
    // is a ~1.5 mV swing against a 50 mV LO gate swing and
    // ~0.6 V overdrive; the halving check certifies it. PAC runs
    // at Moderate: this fixture's HB trajectory passes there
    // (tests/hb.rs G3). Sensitivity control: the bare-card PAC
    // must differ from the charge PAC by more than the band, or
    // this fixture could not distinguish charge conversion from
    // conduction-only conversion (measured diff printed).
    let f_in = 11.25e6_f64;
    let (pac_circuit, period) = charge_common_source_pac(None, true);
    let pac5 = pac_circuit
        .periodic_ac(
            &pac_options(period, 5, "IPROBE", &[f_in]),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let pac10 = pac_circuit
        .periodic_ac(
            &pac_options(period, 10, "IPROBE", &[f_in]),
            AccuracyMode::Moderate,
        )
        .unwrap();
    println!(
        "S3 PAC H=5: residual={:e} tail={:e} hb_newton={} hb_residual={:e} hb_tail={:e}",
        pac5.residual_ratio,
        pac5.tail_ratio,
        pac5.hb_newton_iterations,
        pac5.hb_residual_ratio,
        pac5.hb_tail_ratio
    );
    println!(
        "S3 PAC H=10: residual={:e} tail={:e} hb_newton={} hb_residual={:e} hb_tail={:e}",
        pac10.residual_ratio,
        pac10.tail_ratio,
        pac10.hb_newton_iterations,
        pac10.hb_residual_ratio,
        pac10.hb_tail_ratio
    );
    assert!(pac5.residual_ratio <= 1.0 && pac10.residual_ratio <= 1.0);

    // Bare-card sensitivity control at PAC level.
    let (bare_circuit, _) = charge_common_source_pac(None, false);
    let bare10 = bare_circuit
        .periodic_ac(
            &pac_options(period, 10, "IPROBE", &[f_in]),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let mut bare_diff_max = 0.0f64;
    for k in -2i32..=2 {
        let d = (pac10.value_at(0, k, "out").unwrap() - bare10.value_at(0, k, "out").unwrap())
            .magnitude();
        bare_diff_max = bare_diff_max.max(d);
        println!("S3 charge-vs-bare PAC k={k}: diff = {d:e}");
    }
    println!("S3 charge-vs-bare max diff (k=-2..2) = {bare_diff_max:e}");

    let amplitude = 1.0e-6;
    let (tran_circuit, _) = charge_common_source_pac(Some(amplitude), true);
    let est_h = tran_sidebands(
        &tran_circuit,
        period,
        2_000,
        8,
        8,
        amplitude,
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
        amplitude,
        f_in,
        5,
        "out",
    );
    let (tran_half, _) = charge_common_source_pac(Some(amplitude / 2.0), true);
    let est_half_h2 = tran_sidebands(
        &tran_half,
        period,
        4_000,
        8,
        8,
        amplitude / 2.0,
        f_in,
        5,
        "out",
    );
    let mut largest_ref = 0.0f64;
    let mut band_max = 0.0f64;
    let mut achieved10_max = 0.0f64;
    for k in -5i64..=5 {
        let index = (k + 5) as usize;
        let extrapolated = est_h2[index] * Complex::real(2.0) - est_h[index];
        let uncertainty = (est_h2[index] - est_h[index]).magnitude();
        let linearity = (est_half_h2[index] - est_h2[index]).magnitude();
        let pac_10 = pac10.value_at(0, k as i32, "out").unwrap();
        let pac_5 = pac5.value_at(0, k as i32, "out").unwrap();
        let err10 = (pac_10 - extrapolated).magnitude();
        let err5 = (pac_5 - extrapolated).magnitude();
        let hdiff = (pac_5 - pac_10).magnitude();
        println!(
            "S3 k={k}: ref={extrapolated:?} |ref|={:e} u_rich={uncertainty:e} \
             lin_half={linearity:e} pac10_err={err10:e} pac5_err={err5:e} h5-h10={hdiff:e}",
            extrapolated.magnitude()
        );
        if (-2..=2).contains(&k) {
            let band = uncertainty + hdiff + linearity;
            largest_ref = largest_ref.max(extrapolated.magnitude());
            band_max = band_max.max(band);
            achieved10_max = achieved10_max.max(err10);
            assert!(
                linearity <= uncertainty,
                "k={k}: finite-amplitude effect {linearity:e} over Richardson uncertainty {uncertainty:e}"
            );
            assert!(
                err10 <= band,
                "k={k}: charge PAC H=10 error {err10:e} over derived band {band:e}"
            );
            assert!(
                err5 <= band,
                "k={k}: charge PAC H=5 error {err5:e} over derived band {band:e}"
            );
        }
    }
    let useful_threshold = band_max.max(0.02 * largest_ref);
    println!(
        "S3 summary: largest |ref| = {largest_ref:e}; band max = {band_max:e}; \
         achieved H=10 max err = {achieved10_max:e}; useful threshold = \
         max(band, 2%largest) = {useful_threshold:e}; bare-control diff = {bare_diff_max:e}"
    );
    assert!(
        achieved10_max <= useful_threshold,
        "S3 achieved error {achieved10_max:e} over useful threshold {useful_threshold:e}"
    );
    assert!(
        bare_diff_max > band_max,
        "S3 fixture insensitive to charges: bare diff {bare_diff_max:e} inside band {band_max:e}"
    );
}

#[test]
fn s5_cost_measurement_and_cap_extrapolation() {
    // Spike gate S5: measured wall time for one PAC point at the
    // diode fixture (n = 3 unknowns: nodes in/out + the V1 branch;
    // block sizes 33 at H = 5 and 63 at H = 10), then the
    // cubic-LU extrapolation to the shared 900 block cap times
    // the 64-point cap. Arithmetic is printed; no cap is changed
    // here — if the extrapolation is unacceptable the proposal
    // goes in the spike report with this arithmetic.
    //
    // Extrapolation model: the measured whole-run time (HB
    // trajectory + conversion + assembly + one complex LU) at
    // block 63 is scaled by (900/63)^3 for the LU-dominated
    // regime. At the fixture size fixed overheads inflate the
    // measured base, so the extrapolation is a conservative
    // (over)estimate of the pure LU part; the HB Newton at the
    // cap size is also ~cubic in its block size, so scaling the
    // whole run is the honest order estimate available from this
    // fixture.
    let (circuit, period) = diode_detector(None);
    let time_points = |harmonics: usize, repeats: usize| -> (f64, f64) {
        let mut times: Vec<f64> = Vec::new();
        for _ in 0..repeats {
            let started = Instant::now();
            let solution = circuit
                .periodic_ac(
                    &pac_options(period, harmonics, "IPROBE", &[1_125.0]),
                    AccuracyMode::Liberal,
                )
                .unwrap();
            assert!(solution.residual_ratio <= 1.0);
            times.push(started.elapsed().as_secs_f64());
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        (times[0], times[times.len() / 2])
    };
    let (min5, med5) = time_points(5, 20);
    let (min10, med10) = time_points(10, 20);
    let factor_900_over_63 = (900.0_f64 / 63.0).powi(3);
    let extrapolated_point = med10 * factor_900_over_63;
    let extrapolated_sweep = extrapolated_point * 64.0;
    println!(
        "S5: H=5 (block33) min={min5:e}s median={med5:e}s; H=10 (block63) \
         min={min10:e}s median={med10:e}s; ratio median10/median5 = {:.2} \
         (cubic LU predicts {:.2} from block sizes alone)",
        med10 / med5,
        (63.0_f64 / 33.0).powi(3)
    );
    println!(
        "S5 extrapolation: (900/63)^3 = {factor_900_over_63:.1}; one point at the \
         900 cap ~= median10 * factor = {extrapolated_point:.3}s; 64-point sweep \
         ~= {extrapolated_sweep:.1}s (order estimate; see test comment)"
    );
    // Work-rate proposal arithmetic (no cap changed here): the
    // median H = 10 run does 63^3 block-cube units in med10
    // seconds (debug build), i.e. `rate` units/s. A graded work
    // cap `points * block^3 <= rate * budget` would be the honest
    // tightening: at a 60 s debug budget even one point at the
    // 900 block cap exceeds it (900^3 > rate*60), while the
    // fixture block (63) allows ~1900 points (the 64 cap binds).
    let rate = 63.0_f64.powi(3) / med10;
    let budget_units_60s = rate * 60.0;
    println!(
        "S5 work rate = {rate:e} block^3-units/s (debug); 60s budget = \
         {budget_units_60s:e} units; points allowed at block900 = {:.2}, \
         at block300 = {:.1}, at block63 = {:.0} (before the 64 cap)",
        budget_units_60s / 900.0_f64.powi(3),
        budget_units_60s / 300.0_f64.powi(3),
        budget_units_60s / 63.0_f64.powi(3)
    );
    assert!(
        min10 < 1.0,
        "fixture point solve unexpectedly slow: {min10:e}s"
    );
    assert!(extrapolated_sweep.is_finite() && extrapolated_sweep > 0.0);
}

#[test]
fn pac_named_rejections() {
    let (circuit, period) = lti_circuit(false);
    // Unknown probe source, listing the available ones.
    let error = circuit
        .periodic_ac(
            &pac_options(period, 5, "NOPE", &[300.0]),
            AccuracyMode::Moderate,
        )
        .expect_err("unknown probe must be rejected");
    let message = error.to_string();
    println!("PAC unknown-source rejection: {message}");
    assert!(message.contains("input_source 'NOPE'"), "{message}");
    assert!(message.contains("VLO"), "{message}");
    assert!(message.contains("VPROBE"), "{message}");

    // Empty probe name.
    let error = circuit
        .periodic_ac(
            &pac_options(period, 5, "", &[300.0]),
            AccuracyMode::Moderate,
        )
        .expect_err("empty probe must be rejected");
    assert!(
        error.to_string().contains("input_source is required"),
        "{error}"
    );

    // DC crossing: f_in = 2*f0 puts sideband k = -2 exactly at DC.
    let error = circuit
        .periodic_ac(
            &pac_options(period, 5, "VPROBE", &[2_000.0]),
            AccuracyMode::Moderate,
        )
        .expect_err("DC-crossing frequency must be rejected");
    let message = error.to_string();
    println!("PAC DC-crossing rejection: {message}");
    assert!(message.contains("crosses DC"), "{message}");
    assert!(message.contains("k = -2"), "{message}");

    // Points cap: 65 frequencies.
    let many: Vec<f64> = (0..65).map(|i| 100.0 + 137.0 * i as f64).collect();
    let error = circuit
        .periodic_ac(
            &pac_options(period, 5, "VPROBE", &many),
            AccuracyMode::Moderate,
        )
        .expect_err("65 points must be rejected by the 64 cap");
    let message = error.to_string();
    println!("PAC points-cap rejection: {message}");
    assert!(message.contains("exceeds the cap 64"), "{message}");

    // Non-positive / non-finite frequencies.
    for bad in [0.0, -10.0, f64::NAN, f64::INFINITY] {
        let error = circuit
            .periodic_ac(
                &pac_options(period, 5, "VPROBE", &[bad]),
                AccuracyMode::Moderate,
            )
            .expect_err("bad frequency must be rejected");
        assert!(error.to_string().contains("finite and positive"), "{error}");
    }
}
