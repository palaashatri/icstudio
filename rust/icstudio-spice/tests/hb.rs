//! Harmonic balance: analytic linear fixtures (RC, RL, current-source
//! RC, delayed sine), a sine-driven diode detector against driven
//! PSS, a bare Level-1 MOSFET stage against PSS, charge-bearing
//! Level-1 and BSIM4-subset stages against driven PSS (phase 2), the
//! named refusal of an unbiased rectifier at the harmonic cap, and
//! the named scope rejections.
//!
//! Tolerance derivations are recorded at each assertion. HB is a
//! spectral method: for a linear single-tone circuit its solution is
//! exact at the retained harmonics up to the `GMIN` shunt and Newton
//! rounding (no time-stepping error), while the PSS reference carries
//! backward-Euler error `O(h)` (see tests/pss.rs).

use std::collections::BTreeMap;

use icstudio_models::{DeviceModel, DeviceModelPackage};
use icstudio_spice::{
    AccuracyMode, Circuit, Complex, DiodeModel, HbOptions, HbSolution, MosfetModel, PacOptions,
    PacTrajectory, PssOptions, Waveform, parse_verilog_a,
};

const TAU: f64 = 1e-3;

/// Analytic-error band for the linear phasor fixtures at Conservative
/// accuracy, derived here once and used by all of them.
///
/// The analytic solutions ignore the engine's `GMIN = 1e-12` S shunt
/// on every node. Against the ~1e-3 S branch admittances of these
/// fixtures that perturbs a coefficient by about
/// `gmin * |V| / |Y| ~ 1e-12 * 0.7 / 1.4e-3 ~ 5e-10`. The weighted
/// Newton stopping rule at Conservative (`reltol = 1e-9`,
/// `abstol = vntol = 1e-12`) bounds a coefficient error by roughly
/// `(1e-12 + 1e-9 * 2e-3) / 1.4e-3 ~ 2e-9` V. The asserted band
/// `5e-9` covers both effects with margin; the printed measured
/// errors record how far inside it the runs land.
const ANALYTIC_BAND: f64 = 5.0e-9;

/// RC low-pass (R = 1 k, C = 1 uF, tau = 1 ms) driven by a unit sine
/// with `omega * tau = 1` (same fixture as tests/pss.rs).
fn rc_sine() -> (Circuit, f64) {
    rc_sine_with_delay(0.0)
}

fn rc_sine_with_delay(delay_fraction_of_period: f64) -> (Circuit, f64) {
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
            delay: delay_fraction_of_period * period,
            damping: 0.0,
        },
    );
    circuit.resistor("R1", input, output, 1_000.0);
    circuit.capacitor("C1", output, ground, 1.0e-6);
    (circuit, period)
}

fn hb_options(period: f64, harmonics: usize) -> HbOptions {
    HbOptions {
        period,
        harmonics,
        ..HbOptions::default()
    }
}

/// Harmonic coefficients `[DC, 1cos, 1sin, ...]` of one trace,
/// extracted by an independent DFT over the first
/// `samples_per_period` output points (the last point is the
/// duplicated period endpoint).
fn trace_coefficients(solution: &HbSolution, node: &str) -> Vec<f64> {
    let samples = solution.samples_per_period;
    let harmonics = solution.harmonics;
    let values = &solution.trace(node).unwrap()[..samples];
    let mut coefficients = Vec::with_capacity(2 * harmonics + 1);
    coefficients.push(values.iter().sum::<f64>() / samples as f64);
    for k in 1..=harmonics {
        let mut cos_sum = 0.0;
        let mut sin_sum = 0.0;
        for (index, value) in values.iter().enumerate() {
            let theta = 2.0 * std::f64::consts::PI * index as f64 / samples as f64;
            cos_sum += value * (k as f64 * theta).cos();
            sin_sum += value * (k as f64 * theta).sin();
        }
        coefficients.push(2.0 * cos_sum / samples as f64);
        coefficients.push(2.0 * sin_sum / samples as f64);
    }
    coefficients
}

/// Evaluates the trigonometric polynomial of `coefficients` at time
/// `t` in `[0, period]`.
fn eval_coefficients(coefficients: &[f64], period: f64, t: f64) -> f64 {
    let theta = 2.0 * std::f64::consts::PI * t / period;
    let mut value = coefficients[0];
    let mut k = 1;
    while 2 * k - 1 < coefficients.len() {
        value += coefficients[2 * k - 1] * (k as f64 * theta).cos();
        value += coefficients[2 * k] * (k as f64 * theta).sin();
        k += 1;
    }
    value
}

#[test]
fn analytic_rc_sine_matches_harmonic_balance() {
    let (circuit, period) = rc_sine();
    let operating = circuit.operating_point().unwrap();

    // H = 1: omega*tau = 1 gives |H| = 1/sqrt(2), phase -pi/4, so
    // vout = sin(wt - pi/4)/sqrt(2) = (sin wt - cos wt)/2, i.e.
    // cos1 = -0.5 and sin1 = +0.5.
    let solution = circuit
        .harmonic_balance(&hb_options(period, 1), AccuracyMode::Conservative)
        .unwrap();
    println!(
        "rc H=1: newton={} residual={:e} tail={:e} samples={}",
        solution.newton_iterations,
        solution.residual_ratio,
        solution.tail_ratio,
        solution.samples_per_period
    );
    assert!(solution.residual_ratio <= 1.0, "residual {solution:?}");
    assert!(
        solution.newton_iterations >= 1,
        "no Newton update: {solution:?}"
    );
    assert!(
        solution.newton_iterations <= 25,
        "over the default budget: {solution:?}"
    );
    assert_eq!(solution.harmonics, 1);
    assert_eq!(solution.samples_per_period, 9);
    assert_eq!(solution.times.len(), 10);
    assert_eq!(solution.times[0], 0.0);
    assert!(
        (solution.times.last().unwrap() - period).abs() <= 1e-12 * period,
        "endpoint {} vs period {period}",
        solution.times.last().unwrap()
    );
    assert!(
        solution.trace("0").unwrap().iter().all(|v| *v == 0.0),
        "ground trace must be exactly zero"
    );
    let coeffs = trace_coefficients(&solution, "out");
    let err_cos = (coeffs[1] + 0.5).abs();
    let err_sin = (coeffs[2] - 0.5).abs();
    println!(
        "rc H=1: err_cos={err_cos:e} err_sin={err_sin:e} dc={:e}",
        coeffs[0]
    );
    assert!(
        err_cos <= ANALYTIC_BAND && err_sin <= ANALYTIC_BAND,
        "phasor errors {err_cos:e} / {err_sin:e} over band {ANALYTIC_BAND:e}"
    );
    // DC equals the operating point (the capacitor is DC-open in
    // both; the source is 0 at t = 0).
    let dc_error = (coeffs[0] - operating.voltage("out").unwrap()).abs();
    println!("rc H=1: |dc - OP| = {dc_error:e}");
    assert!(dc_error <= 1e-9, "DC vs operating point {dc_error:e}");

    // H = 5: higher harmonics of a linear response are zero up to
    // rounding (asserted at 1e-12 * coefficient scale).
    let solution5 = circuit
        .harmonic_balance(&hb_options(period, 5), AccuracyMode::Conservative)
        .unwrap();
    let coeffs5 = trace_coefficients(&solution5, "out");
    let scale = coeffs5.iter().map(|c| c.abs()).fold(0.0, f64::max);
    let higher: f64 = coeffs5.iter().skip(3).map(|c| c.abs()).fold(0.0, f64::max);
    println!(
        "rc H=5: residual={:e} tail={:e} higher={higher:e} scale={scale:e}",
        solution5.residual_ratio, solution5.tail_ratio
    );
    assert!(solution5.residual_ratio <= 1.0, "{solution5:?}");
    assert!(solution5.tail_ratio <= 1.0, "{solution5:?}");
    assert!(
        higher <= 1e-12 * scale,
        "higher harmonics {higher:e} over 1e-12 * {scale:e}"
    );
    assert!(
        (coeffs5[1] + 0.5).abs() <= ANALYTIC_BAND && (coeffs5[2] - 0.5).abs() <= ANALYTIC_BAND,
        "H=5 fundamental moved: {:e} / {:e}",
        (coeffs5[1] + 0.5).abs(),
        (coeffs5[2] - 0.5).abs()
    );

    // Delayed sine (delay = period/4): the periodic source is
    // -cos(wt) (cos1 = -A sin(w*delay) = -1, sin1 = A cos(w*delay) = 0),
    // and the RC response lags it by pi/4 with gain 1/sqrt(2):
    // vout = -(cos wt + sin wt)/2, i.e. cos1 = sin1 = -0.5.
    let (delayed, delayed_period) = rc_sine_with_delay(0.25);
    let solution_d = delayed
        .harmonic_balance(&hb_options(delayed_period, 1), AccuracyMode::Conservative)
        .unwrap();
    let coeffs_d = trace_coefficients(&solution_d, "out");
    let in_coeffs = trace_coefficients(&solution_d, "in");
    let err_cos_d = (coeffs_d[1] + 0.5).abs();
    let err_sin_d = (coeffs_d[2] + 0.5).abs();
    println!(
        "rc delayed: err_cos={err_cos_d:e} err_sin={err_sin_d:e} in_cos1={:e} in_sin1={:e}",
        in_coeffs[1], in_coeffs[2]
    );
    assert!(solution_d.residual_ratio <= 1.0, "{solution_d:?}");
    assert!(
        err_cos_d <= ANALYTIC_BAND && err_sin_d <= ANALYTIC_BAND,
        "delayed phasor errors {err_cos_d:e} / {err_sin_d:e}"
    );
    assert!(
        (in_coeffs[1] + 1.0).abs() <= ANALYTIC_BAND && in_coeffs[2].abs() <= ANALYTIC_BAND,
        "input node is not the analytic delayed sine: {in_coeffs:?}"
    );
}

#[test]
fn analytic_rl_and_current_source_rc_match_harmonic_balance() {
    let omega = 1.0 / TAU;
    let frequency = omega / (2.0 * std::f64::consts::PI);
    let period = 1.0 / frequency;

    // RL low-pass: R = 1 k in series, L = 1 H to ground, so
    // omega*L = R at omega*tau = 1. Transfer jwL/(R+jwL) = (1+j)/2:
    // gain 1/sqrt(2), phase +pi/4, hence
    // vout = sin(wt + pi/4)/sqrt(2) = (cos wt + sin wt)/2.
    {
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
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.inductor("L1", output, ground, 1.0);
        let solution = circuit
            .harmonic_balance(&hb_options(period, 1), AccuracyMode::Conservative)
            .unwrap();
        let coeffs = trace_coefficients(&solution, "out");
        let err_cos = (coeffs[1] - 0.5).abs();
        let err_sin = (coeffs[2] - 0.5).abs();
        println!(
            "rl H=1: residual={:e} err_cos={err_cos:e} err_sin={err_sin:e} dc={:e}",
            solution.residual_ratio, coeffs[0]
        );
        assert!(solution.residual_ratio <= 1.0, "{solution:?}");
        assert!(
            err_cos <= ANALYTIC_BAND && err_sin <= ANALYTIC_BAND,
            "RL phasor errors {err_cos:e} / {err_sin:e}"
        );
        assert!(coeffs[0].abs() <= 1e-9, "RL DC {:?} vs OP 0", coeffs[0]);
    }

    // Current-source RC: 1 mA sine into R = 1 k || C = 1 uF at
    // omega*tau = 1. |Z| = R/sqrt(2) at phase -pi/4, so with
    // A*R = 1 V the output is (sin wt - cos wt)/2, as for the
    // voltage-source RC fixture.
    {
        let mut circuit = Circuit::new();
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.current_waveform(
            "I1",
            output,
            ground,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0e-3,
                frequency,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", output, ground, 1_000.0);
        circuit.capacitor("C1", output, ground, 1.0e-6);
        let solution = circuit
            .harmonic_balance(&hb_options(period, 1), AccuracyMode::Conservative)
            .unwrap();
        let coeffs = trace_coefficients(&solution, "out");
        let err_cos = (coeffs[1] + 0.5).abs();
        let err_sin = (coeffs[2] - 0.5).abs();
        println!(
            "current-rc H=1: residual={:e} err_cos={err_cos:e} err_sin={err_sin:e} dc={:e}",
            solution.residual_ratio, coeffs[0]
        );
        assert!(solution.residual_ratio <= 1.0, "{solution:?}");
        assert!(
            err_cos <= ANALYTIC_BAND && err_sin <= ANALYTIC_BAND,
            "current-RC phasor errors {err_cos:e} / {err_sin:e}"
        );
    }
}

/// Biased sine-driven diode detector: a 1.0 V offset, 0.3 V sine
/// drives a 1 k resistor into the output node, where the diode
/// (to ground), a 1 k load and a 0.1 uF capacitor meet. Over a cycle
/// the diode voltage swings ~0.36..0.60 V, so its current varies by
/// orders of magnitude (peak-detector/clamp action) while staying in
/// the exponential region the evaluator differentiates exactly.
fn diode_detector() -> (Circuit, f64) {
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
    (circuit, 1.0e-3)
}

/// Unbiased capacitor-input half-wave rectifier: 1 V sine, series
/// diode into a 10 k load with a 10 uF reservoir capacitor.
fn unbiased_rectifier() -> (Circuit, f64) {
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
            frequency: 1.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.diode("D1", input, output, DiodeModel::default());
    circuit.resistor("RLOAD", output, ground, 10_000.0);
    circuit.capacitor("C1", output, ground, 1.0e-5);
    (circuit, 1.0e-3)
}

#[test]
fn sine_driven_diode_detector_matches_driven_pss() {
    // Accuracy note (recorded, not silent): HB is run at Liberal
    // (reltol 1e-3). At Moderate this fixture's spectrum does not
    // decay to the 1e-6-relative tail gate by H = 10 and HB refuses
    // it by name as harmonics truncated -- that refusal path is
    // asserted for the unbiased rectifier below. The G2 claim here
    // is the HB/PSS agreement at Liberal on a fixture whose tail
    // gate genuinely passes.
    //
    // Band derivation (PSS backward Euler, N = 2000): h = T/2000 =
    // 5e-7 s. The output node's linear time constant is
    // (R1||R2)*C = 500 * 1e-7 = 5e-5 s, so h/tau = 1e-2 (as in
    // tests/pss.rs:67-71) and BE's global error is O(h/tau) times
    // the ~0.25 V output swing, i.e. ~2.5e-3 before allowing a
    // factor of a few for the diode shortening the effective tau
    // near its conduction peaks. The asserted 1e-2 band is that
    // derived BE bound; the printed sup-diff records the margin.
    // HB's own Liberal truncation error on this fixture is bounded
    // by its tail/residual gates at the 1e-3-relative level on a
    // ~0.5 V scale (~5e-4), also inside the band.
    const BAND: f64 = 1.0e-2;

    let (circuit, period) = diode_detector();
    let accuracy = AccuracyMode::Liberal;

    // Cold start by construction: HB seeds the DC block from the
    // operating point with zero harmonics; convergence within the
    // default Newton budget is asserted via newton_iterations.
    let hb10 = circuit
        .harmonic_balance(&hb_options(period, 10), accuracy)
        .unwrap();
    let hb5 = circuit
        .harmonic_balance(&hb_options(period, 5), accuracy)
        .unwrap();
    for (label, solution) in [("H=5", &hb5), ("H=10", &hb10)] {
        println!(
            "diode-detector {label}: newton={} residual={:e} tail={:e}",
            solution.newton_iterations, solution.residual_ratio, solution.tail_ratio
        );
        assert!(solution.residual_ratio <= 1.0, "{label} {solution:?}");
        assert!(solution.tail_ratio <= 1.0, "{label} {solution:?}");
        assert!(
            (1..=25).contains(&solution.newton_iterations),
            "{label} newton {} outside the cold-start budget",
            solution.newton_iterations
        );
    }
    assert_eq!(hb10.samples_per_period, 63);
    assert_eq!(hb10.times.len(), 64);
    assert!((hb10.times.last().unwrap() - period).abs() <= 1e-12 * period);

    // The fixture really exercises the diode: a wide output swing
    // with a strong fundamental, and the input node is the stamped
    // biased sine.
    let out10 = hb10.trace("out").unwrap();
    let (minimum, maximum) = out10
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (lo.min(*v), hi.max(*v))
        });
    println!("diode-detector HB10 out swing [{minimum:.6}, {maximum:.6}]");
    assert!(
        minimum < 0.4 && maximum > 0.55,
        "swing [{minimum}, {maximum}]"
    );
    let coeffs10 = trace_coefficients(&hb10, "out");
    assert!(
        coeffs10[1].abs().max(coeffs10[2].abs()) > 0.05,
        "fundamental too weak (linear fixture?): {coeffs10:?}"
    );
    for (index, &t) in hb10.times.iter().enumerate() {
        let exact_in = 1.0 + 0.3 * (2.0 * std::f64::consts::PI * t / period).sin();
        let input = hb10.trace("in").unwrap()[index];
        assert!(
            (input - exact_in).abs() <= 1e-9,
            "input node at t={t:e}: {input} vs {exact_in}"
        );
    }

    // Successive harmonics: H=5 and H=10 reconstructions agree
    // within the same band (measured change printed).
    let coeffs5 = trace_coefficients(&hb5, "out");
    let mut successive = 0.0f64;
    for step in 0..=2000 {
        let t = period * step as f64 / 2000.0;
        successive = successive.max(
            (eval_coefficients(&coeffs5, period, t) - eval_coefficients(&coeffs10, period, t))
                .abs(),
        );
    }
    println!("diode-detector: HB5->HB10 sup change = {successive:e} (band {BAND:e})");
    assert!(successive <= BAND, "successive-H change {successive:e}");

    // Driven PSS reference at N = 2000 steps/period.
    let pss_options = PssOptions {
        period,
        time_step: period / 2000.0,
        ..PssOptions::default()
    };
    let pss = circuit
        .periodic_steady_state(&pss_options, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "diode-detector PSS: shooting={} evals={} residual={:e}",
        pss.shooting_iterations, pss.period_evaluations, pss.residual_ratio
    );
    assert!(pss.residual_ratio <= 1.0, "{pss:?}");
    assert_eq!(pss.times.len(), 2001);
    let pss_out = pss.trace("out").unwrap();
    let mut worst = 0.0f64;
    let mut worst_t = 0.0f64;
    for (index, &t) in pss.times.iter().enumerate() {
        let diff = (eval_coefficients(&coeffs10, period, t) - pss_out[index]).abs();
        if diff > worst {
            worst = diff;
            worst_t = t;
        }
    }
    println!("diode-detector: HB10 vs PSS sup diff = {worst:e} at t={worst_t:e} (band {BAND:e})");
    assert!(
        worst <= BAND,
        "HB vs PSS sup diff {worst:e} at t={worst_t:e}"
    );
}

#[test]
fn unbiased_rectifier_is_refused_as_truncated_at_the_harmonic_cap() {
    // Boundary evidence for the G2 fixture choice above: an
    // unbiased capacitor-input rectifier solves (residual-wise) but
    // its source pulse current still carries ~18x the Liberal tail
    // gate at k = 10, so HB correctly refuses it by name as
    // harmonics truncated (H is capped at 10 in this phase) rather
    // than returning a silently truncated answer.
    let (circuit, period) = unbiased_rectifier();
    let error = circuit
        .harmonic_balance(&hb_options(period, 10), AccuracyMode::Liberal)
        .expect_err("unbiased rectifier must be refused at H=10");
    let message = error.to_string();
    println!("unbiased rectifier refusal: {message}");
    assert!(message.contains("harmonics truncated"), "{message}");
    assert!(message.contains("tail_ratio"), "{message}");
    assert!(message.contains("(raise H)"), "{message}");
}

/// Bare (capacitance-free) Level-1 common-source stage: 1.8 V drain
/// supply through 10 k to the drain, gate biased at 1.0 V with a
/// 0.1 V sine, source/bulk grounded. The stage stays in saturation
/// over the swing (Vds ~1.6 V >> overdrive ~0.6 V), so its response
/// is smooth and the H = 10 spectrum has decayed.
fn mosfet_common_source() -> (Circuit, f64) {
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
            amplitude: 0.1,
            frequency: 1.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("RD", vdd, output, 10_000.0);
    let model = MosfetModel {
        lambda: 0.02,
        ..MosfetModel::nmos(0.4, 1.0e-3)
    };
    // Bare card: MosfetModel::nmos has no capacitances, so this is
    // the conduction-only device HB supports.
    assert!(!model.has_capacitances());
    circuit.mosfet("M1", output, input, ground, ground, 1.0, 10.0, model);
    (circuit, 1.0e-3)
}

#[test]
fn bare_level1_mosfet_matches_driven_pss() {
    // Both solvers converge to the same algebraic equations here
    // (no reactive element): HB spectrally at Moderate, PSS by
    // shooting at Moderate with N = 2000. Each is then only as
    // accurate as its weighted Newton tolerance (~1e-6 relative on
    // a ~1.8 V scale, i.e. a few e-6 V), so the asserted 1e-4 band
    // carries an order-of-magnitude margin over either solver's
    // stopping error; a wrong MOSFET terminal pattern would show
    // up at the 0.01..0.1 V scale of the output swing.
    const BAND: f64 = 1.0e-4;
    let (circuit, period) = mosfet_common_source();
    let hb = circuit
        .harmonic_balance(&hb_options(period, 10), AccuracyMode::Moderate)
        .unwrap();
    println!(
        "mosfet HB10: newton={} residual={:e} tail={:e}",
        hb.newton_iterations, hb.residual_ratio, hb.tail_ratio
    );
    assert!(hb.residual_ratio <= 1.0, "{hb:?}");
    assert!(hb.tail_ratio <= 1.0, "{hb:?}");
    assert!(
        (1..=25).contains(&hb.newton_iterations),
        "newton {} outside the cold-start budget",
        hb.newton_iterations
    );
    let coeffs = trace_coefficients(&hb, "out");
    let fundamental = coeffs[1].hypot(coeffs[2]);
    println!("mosfet HB10: out fundamental magnitude = {fundamental:e}");
    assert!(
        fundamental > 0.01,
        "gate drive does not move the output: {coeffs:?}"
    );

    let pss_options = PssOptions {
        period,
        time_step: period / 2000.0,
        ..PssOptions::default()
    };
    let pss = circuit
        .periodic_steady_state(&pss_options, AccuracyMode::Moderate)
        .unwrap();
    assert!(pss.residual_ratio <= 1.0, "{pss:?}");
    let pss_out = pss.trace("out").unwrap();
    let mut worst = 0.0f64;
    for (index, &t) in pss.times.iter().enumerate() {
        worst = worst.max((eval_coefficients(&coeffs, period, t) - pss_out[index]).abs());
    }
    println!("mosfet: HB10 vs PSS sup diff = {worst:e} (band {BAND:e})");
    assert!(worst <= BAND, "HB vs PSS sup diff {worst:e}");
}

/// Charge-bearing Level-1 common-source stage for the phase-2 G3
/// check: 1.8 V drain supply through 2 k to the output, a discrete
/// 5 pF load, gate biased at 1.0 V with a 0.05 V sine at 10 MHz, and
/// a demo-capacitance NMOS card (the `tests/capacitance.rs` pattern,
/// metres throughout).
///
/// Scaling note: against the capacitance.rs geometry (`W = 10 um`,
/// `kp = 2e-4`) the width here is x100 (`W = 1 mm`) and `kp` is
/// divided by the same x100 (`2e-6`), so `beta = kp * W/L` — and
/// hence the bias current, `gm`, and the conduction-only response —
/// is unchanged, while `Cox * W * L` (and with it every terminal
/// charge) is x100. At the bare demo geometry and 10 MHz the drain
/// displacement current would move the output by only ~0.1 mV, far
/// inside any PSS backward-Euler band, and the G3 comparison would
/// be vacuous; scaled, the feedthrough displacement
/// (`dQd/dVg = -0.2 * CoxWL` in saturation, ~3.5 pF here) drives
/// ~10 uA at the output fundamental, a >10 mV effect the test
/// measures directly against a bare-card control. The swing stays
/// in saturation over the cycle (`Vgs` 0.95-1.05 V against
/// `Vth = 0.4 V`; `Vds` ~0.9-1.2 V against overdrive ~0.55-0.65 V),
/// so the charge and conduction functions are smooth (polynomial /
/// square-root junction terms away from their clamps) and the
/// H = 10 spectrum decays — a moderate-swing CS fixture rather than
/// an inverter, whose rail-to-rail swing crosses every region
/// boundary and the charge threshold kink each cycle.
fn level1_charge_common_source() -> (Circuit, f64) {
    level1_common_source_with_card(true)
}

/// Identical stage with a bare (capacitance-free) card of the same
/// `beta`: the phase-2 control that isolates the charge conversion.
fn level1_bare_common_source_scaled() -> (Circuit, f64) {
    level1_common_source_with_card(false)
}

fn level1_common_source_with_card(demo: bool) -> (Circuit, f64) {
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
    (circuit, 1.0e-7)
}

/// G3 sup-error band for the two charge-bearing fixtures below,
/// derived from the PSS reference's backward-Euler error exactly as
/// in tests/pss.rs (BE is first order, global error `O(h/tau)`).
/// Both fixtures share the output network `RD = 2 k` with
/// `CL = 5 pF` to ground (device drain charges add ~1 pF more, and
/// the MOSFET output resistance of >100 kohm in parallel with RD
/// lowers the resistance by <2%), so the output time constant is
/// `tau >= ~10 ns` at either bias. PSS runs `N = 2000` steps per
/// 100 ns period, i.e. `h = 50 ps` and `h/tau = 5e-3`. Against a
/// conservative output-swing scale of 0.2 V (measured fundamentals
/// are ~0.10 V Level-1 / ~0.06 V BSIM), `O(h/tau)` gives a ~1e-3 V
/// BE error; allowing the customary factor of a few for the
/// nonlinear/device-capacitance shortening of the effective tau
/// (as in the diode-detector band above) gives the asserted
/// `3e-3`. HB's own Moderate truncation/residual errors are gated
/// at ~1e-6 relative (~1e-7 V here) and are negligible inside the
/// band. The printed sup diffs record the actual margin (both
/// fixtures measured ~1e-4, i.e. >20x inside the band, on the
/// recorded run), and the Level-1 bare-card control below shows
/// the charge effect itself (printed, ~2.6e-2) exceeds the band by
/// ~9x, so the comparison cannot pass vacuously.
const CHARGE_BAND: f64 = 3.0e-3;

#[test]
fn charge_level1_common_source_matches_driven_pss() {
    let (circuit, period) = level1_charge_common_source();
    let hb = circuit
        .harmonic_balance(&hb_options(period, 10), AccuracyMode::Moderate)
        .unwrap();
    println!(
        "level1-charge HB10: newton={} residual={:e} tail={:e}",
        hb.newton_iterations, hb.residual_ratio, hb.tail_ratio
    );
    assert!(hb.residual_ratio <= 1.0, "{hb:?}");
    assert!(hb.tail_ratio <= 1.0, "{hb:?}");
    let coeffs = trace_coefficients(&hb, "out");
    let fundamental = coeffs[1].hypot(coeffs[2]);
    println!("level1-charge HB10: out fundamental magnitude = {fundamental:e}");
    assert!(
        fundamental > 0.01,
        "gate drive does not move output: {coeffs:?}"
    );

    // Sensitivity control: the identical stage with a bare card
    // (same beta, no device charges) must move the HB output by
    // more than the G3 band, or this fixture cannot distinguish
    // charge conversion from conduction-only HB.
    let (bare, _) = level1_bare_common_source_scaled();
    let bare_hb = bare
        .harmonic_balance(&hb_options(period, 10), AccuracyMode::Moderate)
        .unwrap();
    let bare_coeffs = trace_coefficients(&bare_hb, "out");
    let mut charge_effect = 0.0f64;
    for step in 0..=2000 {
        let t = period * step as f64 / 2000.0;
        charge_effect = charge_effect.max(
            (eval_coefficients(&coeffs, period, t) - eval_coefficients(&bare_coeffs, period, t))
                .abs(),
        );
    }
    println!(
        "level1-charge: charge-vs-bare HB sup diff = {charge_effect:e} (band {CHARGE_BAND:e})"
    );
    assert!(
        charge_effect > CHARGE_BAND,
        "fixture insensitive to charges: {charge_effect:e}"
    );

    let pss_options = PssOptions {
        period,
        time_step: period / 2000.0,
        ..PssOptions::default()
    };
    let pss = circuit
        .periodic_steady_state(&pss_options, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "level1-charge PSS: shooting={} evals={} residual={:e}",
        pss.shooting_iterations, pss.period_evaluations, pss.residual_ratio
    );
    assert!(pss.residual_ratio <= 1.0, "{pss:?}");
    let pss_out = pss.trace("out").unwrap();
    let mut worst = 0.0f64;
    let mut worst_t = 0.0f64;
    for (index, &t) in pss.times.iter().enumerate() {
        let diff = (eval_coefficients(&coeffs, period, t) - pss_out[index]).abs();
        if diff > worst {
            worst = diff;
            worst_t = t;
        }
    }
    println!(
        "level1-charge: HB10 vs PSS sup diff = {worst:e} at t={worst_t:e} (band {CHARGE_BAND:e})"
    );
    assert!(
        worst <= CHARGE_BAND,
        "HB vs PSS sup diff {worst:e} at t={worst_t:e}"
    );
}

/// BSIM4-subset common-source stage for the phase-2 smoke check:
/// same topology, bias frequencies, and load as the Level-1 G3
/// fixture, with the demo BSIM4 card (tests/capacitance.rs) scaled
/// as documented there: width x500 (2 um -> 1 mm) and `u0` /500
/// (400 -> 0.8), which keeps `mu * Cox * W/L` — hence bias current
/// and `gm` — at the demo value while `Cox * W * L` scales x500 so
/// the subset's terminal charges are resolvable at 10 MHz. Gate
/// swing 0.85-0.95 V stays well above the subset threshold
/// (`Vth ~ 0.45 - 0.05 * Vds ~ 0.38 V` at this bias), so no sample
/// crosses the strong-inversion charge kink
/// (`Bsim4Subset::terminal_charges` is zero below threshold while
/// conduction is smooth subthreshold); a threshold-crossing swing
/// is exactly the case the HB tail guard is expected to refuse
/// (see the module docs), and is not forced here.
fn bsim_charge_common_source() -> (Circuit, f64) {
    bsim_common_source_with_swing(0.9, 0.05)
}

/// The BSIM fixture above at a caller-chosen gate swing (used by
/// the threshold-crossing refusal test).
fn bsim_common_source_with_swing(offset: f64, amplitude: f64) -> (Circuit, f64) {
    let card = match DeviceModelPackage::open_demo_bsim4().device("nmos") {
        Some(DeviceModel::Bsim4(card)) => *card,
        other => panic!("open_demo_bsim4 must declare an nmos card: {other:?}"),
    };
    let mut card = card;
    card.width = 1.0e-3;
    card.u0 = 0.8;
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
            offset,
            amplitude,
            frequency: 1.0e7,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("RD", vdd, output, 2_000.0);
    circuit.capacitor("CL", output, ground, 5.0e-12);
    circuit.bsim4_mosfet("M1", output, input, ground, ground, card);
    (circuit, 1.0e-7)
}

#[test]
fn charge_bsim_common_source_matches_driven_pss() {
    let (circuit, period) = bsim_charge_common_source();
    let hb = circuit
        .harmonic_balance(&hb_options(period, 10), AccuracyMode::Moderate)
        .unwrap();
    println!(
        "bsim-charge HB10: newton={} residual={:e} tail={:e}",
        hb.newton_iterations, hb.residual_ratio, hb.tail_ratio
    );
    assert!(hb.residual_ratio <= 1.0, "{hb:?}");
    assert!(hb.tail_ratio <= 1.0, "{hb:?}");
    let coeffs = trace_coefficients(&hb, "out");
    let fundamental = coeffs[1].hypot(coeffs[2]);
    println!("bsim-charge HB10: out fundamental magnitude = {fundamental:e}");
    assert!(
        fundamental > 0.005,
        "gate drive does not move output: {coeffs:?}"
    );

    let pss_options = PssOptions {
        period,
        time_step: period / 2000.0,
        ..PssOptions::default()
    };
    let pss = circuit
        .periodic_steady_state(&pss_options, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "bsim-charge PSS: shooting={} evals={} residual={:e}",
        pss.shooting_iterations, pss.period_evaluations, pss.residual_ratio
    );
    assert!(pss.residual_ratio <= 1.0, "{pss:?}");
    let pss_out = pss.trace("out").unwrap();
    let mut worst = 0.0f64;
    let mut worst_t = 0.0f64;
    for (index, &t) in pss.times.iter().enumerate() {
        let diff = (eval_coefficients(&coeffs, period, t) - pss_out[index]).abs();
        if diff > worst {
            worst = diff;
            worst_t = t;
        }
    }
    println!(
        "bsim-charge: HB10 vs PSS sup diff = {worst:e} at t={worst_t:e} (band {CHARGE_BAND:e})"
    );
    assert!(
        worst <= CHARGE_BAND,
        "HB vs PSS sup diff {worst:e} at t={worst_t:e}"
    );
}

fn expect_hb_rejection(circuit: &Circuit, options: &HbOptions, needles: &[&str]) {
    let error = circuit
        .harmonic_balance(options, AccuracyMode::Moderate)
        .expect_err("HB must reject this circuit/options");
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
fn named_rejections_are_named() {
    let valid = hb_options(1.0e-3, 5);

    // Pulse source.
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VP",
            input,
            ground,
            Waveform::Pulse {
                initial: 0.0,
                pulsed: 1.0,
                delay: 0.0,
                rise: 0.0,
                fall: 0.0,
                width: 1.0e-4,
                period: 1.0e-3,
            },
        );
        circuit.resistor("R1", input, ground, 1_000.0);
        expect_hb_rejection(&circuit, &valid, &["pulse source", "VP"]);
    }

    // PWL source.
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VWL",
            input,
            ground,
            Waveform::pwl(vec![(0.0, 0.0), (1.0e-3, 1.0)]).unwrap(),
        );
        circuit.resistor("R1", input, ground, 1_000.0);
        expect_hb_rejection(&circuit, &valid, &["PWL source", "VWL"]);
    }

    // Damped sine.
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VD",
            input,
            ground,
            Waveform::Sine {
                offset: 0.0,
                amplitude: 1.0,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 10.0,
            },
        );
        circuit.resistor("R1", input, ground, 1_000.0);
        expect_hb_rejection(&circuit, &valid, &["damped sine", "VD"]);
    }

    // Sine frequency mismatch (1.5 kHz into a 1 ms period): formerly
    // the only refusal shape (any frequency but exactly 1/period);
    // under bounded commensurate multi-tone HB a non-integer
    // frequency * period is the named incommensurate refusal (the
    // dedicated commensurate refusal test below prints it verbatim).
    // A 2 kHz sine into the same period is now harmonic 2, accepted.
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
                frequency: 1.5e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", input, ground, 1_000.0);
        expect_hb_rejection(
            &circuit,
            &valid,
            &["not commensurate", "VS", "1.5e3", "QPSS deferred"],
        );
    }

    // AC-phasor-only drive.
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_source_ac("VAC", input, ground, 0.0, Complex::real(1.0));
        circuit.resistor("R1", input, ground, 1_000.0);
        expect_hb_rejection(&circuit, &valid, &["AC-phasor-only", "VAC"]);
    }

    // No periodic source (DC only): autonomous belongs to PSS.
    {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDC", input, ground, 1.0);
        circuit.resistor("R1", input, output, 1_000.0);
        circuit.resistor("R2", output, ground, 1_000.0);
        expect_hb_rejection(&circuit, &valid, &["no periodic source", "autonomous PSS"]);
    }

    // Harmonic counts out of range.
    {
        let (circuit, period) = rc_sine();
        expect_hb_rejection(
            &circuit,
            &hb_options(period, 0),
            &["harmonics must be between 1 and 10", "got 0"],
        );
        expect_hb_rejection(
            &circuit,
            &hb_options(period, 11),
            &["harmonics must be between 1 and 10", "got 11"],
        );
    }

    // Verilog-A element (cheap memoryless resistor module).
    {
        const VA_RESISTOR: &str = "\
module va_resistor(p, n);
  parameter real r = 1k;
  analog begin
    I(p, n) <+ V(p, n) / r;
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
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit
            .verilog_a("RVA", &module, &[(0, input), (1, output)], &BTreeMap::new())
            .unwrap();
        circuit.resistor("R2", output, ground, 1_000.0);
        expect_hb_rejection(&circuit, &valid, &["Verilog-A", "RVA"]);
    }
}

/// Scaled CMOS inverter for the recorded refusal below: the
/// `tests/capacitance.rs` inverter geometry scaled x100 in width
/// with `kp` divided by x100 (same `beta`, x100 charges), sine
/// driven 0.45..1.35 V at 10 MHz with a 5 pF load.
fn charge_inverter() -> (Circuit, f64) {
    let period = 1.0e-7;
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
            offset: 0.9,
            amplitude: 0.45,
            frequency: 1.0e7,
            delay: 0.0,
            damping: 0.0,
        },
    );
    let pmos = MosfetModel {
        lambda: 0.02,
        ..MosfetModel::pmos(0.4, 1.0e-6)
    }
    .with_demo_capacitances();
    let nmos = MosfetModel {
        lambda: 0.02,
        ..MosfetModel::nmos(0.4, 2.0e-6)
    }
    .with_demo_capacitances();
    circuit.mosfet("MP", output, input, vdd, vdd, 2.0e-3, 1.0e-6, pmos);
    circuit.mosfet("MN", output, input, ground, ground, 1.0e-3, 1.0e-6, nmos);
    circuit.capacitor("CL", output, ground, 5.0e-12);
    (circuit, period)
}

#[test]
fn sine_driven_charge_inverter_is_refused_at_the_harmonic_cap() {
    // Recorded fixture-choice evidence for the G3 Level-1 check
    // above (which uses the moderate-swing CS stage instead): this
    // rail-to-rail-ish sine-driven inverter crosses every region
    // boundary and both charge threshold kinks each cycle, and HB
    // refuses it at H = 10 rather than returning a truncated
    // spectrum. Measured on the recorded run: at Liberal the
    // converged solution's tail_ratio = 22.03 (harmonics truncated);
    // at Moderate the Newton budget is exhausted first (25
    // iterations / 35 evaluations, best residual_ratio = 1.53e-5 at
    // H = 10). Both failures are asserted by name; neither is forced
    // into a pass by a wider band.
    let (circuit, period) = charge_inverter();
    let moderate = circuit
        .harmonic_balance(&hb_options(period, 10), AccuracyMode::Moderate)
        .expect_err("inverter must not converge at H=10 Moderate");
    let moderate = moderate.to_string();
    println!("inverter refusal (Moderate): {moderate}");
    assert!(moderate.contains("did not converge"), "{moderate}");

    let liberal = circuit
        .harmonic_balance(&hb_options(period, 10), AccuracyMode::Liberal)
        .expect_err("inverter must be refused as truncated at H=10 Liberal");
    let liberal = liberal.to_string();
    println!("inverter refusal (Liberal): {liberal}");
    assert!(liberal.contains("harmonics truncated"), "{liberal}");
    assert!(liberal.contains("tail_ratio"), "{liberal}");
    assert!(liberal.contains("(raise H)"), "{liberal}");
}

#[test]
fn bsim_threshold_crossing_swing_is_refused_at_the_harmonic_cap() {
    // Recorded kink evidence for the BSIM smoke check above (which
    // uses a strong-inversion swing): with the gate swinging
    // 0.1..0.7 V across the subset threshold (`Vth ~ 0.38 V` at
    // this bias), the intrinsic charge is zero below threshold
    // and turns on above it, putting a kink in `Q(V(t))` whose
    // Fourier decay is only algebraic. Measured on the recorded
    // run at H = 10: tail_ratio = 3.36e3 at Moderate (3.36 at
    // Liberal), so the tail guard refuses the run by name at both
    // accuracies instead of returning a silently truncated
    // spectrum — exactly the behaviour the module docs describe.
    let (circuit, period) = bsim_common_source_with_swing(0.4, 0.3);
    let error = circuit
        .harmonic_balance(&hb_options(period, 10), AccuracyMode::Moderate)
        .expect_err("threshold-crossing BSIM swing must be refused at H=10");
    let message = error.to_string();
    println!("bsim kink refusal: {message}");
    assert!(message.contains("harmonics truncated"), "{message}");
    assert!(message.contains("tail_ratio"), "{message}");
    assert!(message.contains("(raise H)"), "{message}");
}

/// Gate 5 (single-tone commensurate regression + same-process determinism):
/// the `k_s = 1` path preserves the single-tone HB solution (`phase
/// 1.0 * omega0 * delay`, blocks `(2k_s-1, 2k_s) = (1, 2)`). Cross-platform
/// FMA/libm differences can shift IEEE-754 low bits between macOS/aarch64
/// and Linux/Windows x86_64, so recorded reference values are checked within
/// a tight tolerance (`rel <= 1e-9` or `abs <= 1e-12`), while two runs in the
/// same process are asserted bit-identical via `.to_bits()`.
#[test]
fn single_tone_fixtures_bit_identical_after_commensurate_generalization() {
    const ABS_TOL: f64 = 1.0e-12;
    const REL_TOL: f64 = 1.0e-9;
    let check_fixture = |label: &str,
                         circuit: Circuit,
                         period: f64,
                         mode: AccuracyMode,
                         expected_newton: usize,
                         expected_residual_bits: u64,
                         expected_tail_bits: u64,
                         expected_samples: &[(&str, usize, u64)]| {
        let within_tol = |actual: f64, expected: f64| -> bool {
            (actual - expected).abs() <= ABS_TOL.max(REL_TOL * expected.abs())
        };
        let options = hb_options(period, 5);
        let sol = circuit.harmonic_balance(&options, mode).unwrap();
        let sol_repeat = circuit.harmonic_balance(&options, mode).unwrap();
        println!(
            "gate5 {label}: newton={} residual={:e} (bits={:016x}) tail={:e} (bits={:016x})",
            sol.newton_iterations,
            sol.residual_ratio,
            sol.residual_ratio.to_bits(),
            sol.tail_ratio,
            sol.tail_ratio.to_bits()
        );
        assert_eq!(sol.newton_iterations, expected_newton, "{label} newton");
        assert_eq!(
            sol_repeat.newton_iterations, sol.newton_iterations,
            "{label} repeat newton"
        );
        let expected_residual = f64::from_bits(expected_residual_bits);
        let expected_tail = f64::from_bits(expected_tail_bits);
        assert!(
            within_tol(sol.residual_ratio, expected_residual),
            "{label} residual_ratio={:e} vs {expected_residual:e} outside tolerance",
            sol.residual_ratio
        );
        assert!(
            within_tol(sol.tail_ratio, expected_tail),
            "{label} tail_ratio={:e} vs {expected_tail:e} outside tolerance",
            sol.tail_ratio
        );
        assert_eq!(
            sol_repeat.residual_ratio.to_bits(),
            sol.residual_ratio.to_bits(),
            "{label} residual_ratio must be deterministic in-process"
        );
        assert_eq!(
            sol_repeat.tail_ratio.to_bits(),
            sol.tail_ratio.to_bits(),
            "{label} tail_ratio must be deterministic in-process"
        );
        for &(node, index, bits) in expected_samples {
            let actual = sol.trace(node).unwrap()[index];
            let expected = f64::from_bits(bits);
            println!(
                "gate5 {label} {node}[{index}] actual={actual:e} ({:016x}) expected={expected:e} ({bits:016x})",
                actual.to_bits()
            );
            assert!(
                within_tol(actual, expected),
                "{label} {node}[{index}]={actual:e} vs expected={expected:e} outside tol"
            );
        }
        for node in ["in", "out"] {
            let a = sol.trace(node).unwrap();
            let b = sol_repeat.trace(node).unwrap();
            assert_eq!(a.len(), b.len(), "{label} {node} length");
            for (index, (va, vb)) in a.iter().zip(b.iter()).enumerate() {
                assert_eq!(
                    va.to_bits(),
                    vb.to_bits(),
                    "{label} {node}[{index}] not deterministic in-process"
                );
            }
        }
    };

    let (rc_circuit, rc_period) = rc_sine();
    let rc_expected: [(&str, usize, u64); 12] = [
        ("in", 0, 0x0000_0000_0000_0000),
        ("in", 1, 0x3fc8_3962_80a0_ac90),
        ("in", 5, 0x3fea_1101_9645_4196),
        ("in", 17, 0xbfb8_5597_c547_53ea),
        ("in", 32, 0xbfc8_3962_80a0_aca0),
        ("in", 33, 0xbcb1_a626_3314_5c07),
        ("out", 0, 0xbfdf_ffff_ff76_8fa1),
        ("out", 1, 0xbfd9_5d9d_1a88_c976),
        ("out", 5, 0x3fbe_04b8_521d_3e0c),
        ("out", 17, 0x3fdc_d034_f5bf_78d3),
        ("out", 32, 0xbfe2_bd27_2d6c_8fe0),
        ("out", 33, 0xbfdf_ffff_ff76_8fa3),
    ];
    check_fixture(
        "rc5",
        rc_circuit,
        rc_period,
        AccuracyMode::Conservative,
        1,
        0x0000_0000_0000_0000,
        0x0000_0000_0000_0000,
        &rc_expected,
    );

    let (diode_circuit, diode_period) = diode_detector();
    let diode_expected: [(&str, usize, u64); 8] = [
        ("in", 0, 0x3ff0_0000_0000_0000),
        ("in", 10, 0x3ff4_8937_8db5_262a),
        ("in", 31, 0x3fec_6e9a_338a_c366),
        ("in", 33, 0x3fef_ffff_ffff_ffff),
        ("out", 0, 0x3fdd_3b81_7c62_0b40),
        ("out", 10, 0x3fe3_0ae3_110a_5f5c),
        ("out", 31, 0x3fda_3588_de3b_0a83),
        ("out", 33, 0x3fdd_3b81_7c62_0b3f),
    ];
    check_fixture(
        "diode5",
        diode_circuit,
        diode_period,
        AccuracyMode::Liberal,
        7,
        0x3f43_1d61_489c_e64f,
        0x3fea_a5d4_8a9d_9038,
        &diode_expected,
    );
}

/// Two-tone linear RC fixture (gate 1): `fc = 1 kHz` is the HB
/// fundamental (`period = 1 ms`); a 1.0 V voltage sine at `2*fc`
/// drives the input node and a 1 mA current sine at `3*fc` (delay
/// `period/4`, which exercises the `k_s * omega0 * delay` phase)
/// injects into the output node of the usual `R = 1 k`, `C = 1 uF`
/// low-pass (`tau = R*C = 1 ms`, so `omega0 * tau = 2*pi` and at
/// harmonic `k`, `k*omega0*tau = 2*pi*k`... see the analytic
/// derivation in the test).
fn two_tone_rc() -> (Circuit, f64) {
    let period = 1.0e-3;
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
            frequency: 2.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("R1", input, output, 1_000.0);
    circuit.capacitor("C1", output, ground, 1.0e-6);
    circuit.current_waveform(
        "I1",
        output,
        ground,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 1.0e-3,
            frequency: 3.0e3,
            delay: period / 4.0,
            damping: 0.0,
        },
    );
    (circuit, period)
}

#[test]
fn analytic_two_tone_rc_matches_harmonic_balance() {
    // Gate 1 (linear analytic, AC superposition): at harmonic `k`
    // the RC equations `tau*vdot + v = u` (voltage drive, `u` the
    // input coefficients) and `C*vdot + v/R = i` (current drive into
    // the output, with the input node an AC short through the ideal
    // voltage source so the load is the same `R || C`) both solve,
    // with `m = k*omega0*tau`, as
    //   a = (drive_cos - m*drive_sin) / (1 + m^2),
    //   b = (m*drive_cos + drive_sin) / (1 + m^2)
    // for output coefficients `(a, b)` (cos, sin); for the current
    // drive the drive coefficients are `R * (Ic, Is)`. The voltage
    // tone at k=2 (delay 0) has `(0, 1)`; the current tone at k=3
    // (delay period/4, phase `3*omega0*period/4 = 3*pi/2`) has
    // `(Ic, Is) = (+1 mA, 0)`. All other harmonics are zero. The
    // asserted band is the existing `ANALYTIC_BAND` (GMIN shunt +
    // Conservative Newton stopping, derived at the top of this
    // file): at k=2,3 the branch admittance is larger than at k=1,
    // so both error terms are no larger than in the k=1 fixture.
    let (circuit, period) = two_tone_rc();
    let omega0 = 2.0 * std::f64::consts::PI / period;
    let tau = 1.0e-3;
    let solution = circuit
        .harmonic_balance(&hb_options(period, 5), AccuracyMode::Conservative)
        .unwrap();
    println!(
        "two-tone rc H=5: newton={} residual={:e} tail={:e} samples={}",
        solution.newton_iterations,
        solution.residual_ratio,
        solution.tail_ratio,
        solution.samples_per_period
    );
    assert!(solution.residual_ratio <= 1.0, "{solution:?}");
    assert!(solution.tail_ratio <= 1.0, "{solution:?}");
    let coeffs = trace_coefficients(&solution, "out");
    let in_coeffs = trace_coefficients(&solution, "in");
    let solve = |k: usize, drive_cos: f64, drive_sin: f64| -> (f64, f64) {
        let m = k as f64 * omega0 * tau;
        (
            (drive_cos - m * drive_sin) / (1.0 + m * m),
            (m * drive_cos + drive_sin) / (1.0 + m * m),
        )
    };
    let phase3 = 3.0 * omega0 * (period / 4.0);
    let (ic3, is3) = (-1.0e-3 * phase3.sin(), 1.0e-3 * phase3.cos());
    for k in 1..=5usize {
        let (exp_cos, exp_sin) = match k {
            2 => solve(k, 0.0, 1.0),
            3 => solve(k, 1_000.0 * ic3, 1_000.0 * is3),
            _ => (0.0, 0.0),
        };
        let (act_cos, act_sin) = (coeffs[2 * k - 1], coeffs[2 * k]);
        let err_cos = (act_cos - exp_cos).abs();
        let err_sin = (act_sin - exp_sin).abs();
        println!(
            "two-tone rc k={k}: expected=({exp_cos:e}, {exp_sin:e}) \
             actual=({act_cos:e}, {act_sin:e}) err=({err_cos:e}, {err_sin:e})"
        );
        assert!(
            err_cos <= ANALYTIC_BAND && err_sin <= ANALYTIC_BAND,
            "k={k} phasor errors {err_cos:e} / {err_sin:e} over band {ANALYTIC_BAND:e}"
        );
        let (exp_in_cos, exp_in_sin) = if k == 2 { (0.0, 1.0) } else { (0.0, 0.0) };
        let err_in_cos = (in_coeffs[2 * k - 1] - exp_in_cos).abs();
        let err_in_sin = (in_coeffs[2 * k] - exp_in_sin).abs();
        println!(
            "two-tone rc in k={k}: actual=({:e}, {:e}) err=({err_in_cos:e}, {err_in_sin:e})",
            in_coeffs[2 * k - 1],
            in_coeffs[2 * k]
        );
        assert!(
            err_in_cos <= ANALYTIC_BAND && err_in_sin <= ANALYTIC_BAND,
            "input k={k} errors {err_in_cos:e} / {err_in_sin:e}"
        );
    }
    println!(
        "two-tone rc: dc={:e} (OP-seeded linear cold start; stages pop the k=2/k=3 drives)",
        coeffs[0]
    );
}

/// Two-tone diode detector (gates 2 and 3): the `diode_detector`
/// topology with the single 1 kHz sine replaced by two series
/// voltage sines summing at the input node -- 1.0 V offset + 0.15 V
/// at `2*fc` and 0.10 V at `3*fc` (`fc = 1 kHz`, common period
/// 1 ms). With `probe`, a distinct DC probe current source sits at
/// the output node for PAC (the `tests/pac_pss_trajectory.rs`
/// pattern: the probe element itself is quiescent, PAC drives it
/// with a unit phasor).
fn two_tone_diode_detector(probe: bool) -> (Circuit, f64) {
    let mut circuit = Circuit::new();
    let a = circuit.node("a");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "V1",
        a,
        ground,
        Waveform::Sine {
            offset: 1.0,
            amplitude: 0.15,
            frequency: 2.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.voltage_waveform(
        "V2",
        input,
        a,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 0.1,
            frequency: 3.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("R1", input, output, 1_000.0);
    circuit.diode("D1", output, ground, DiodeModel::default());
    circuit.resistor("R2", output, ground, 1_000.0);
    circuit.capacitor("C1", output, ground, 1.0e-7);
    if probe {
        circuit.current_source("IPROBE", output, ground, 0.0);
    }
    (circuit, 1.0e-3)
}

#[test]
fn two_tone_diode_detector_matches_driven_pss() {
    // Gate 2 (nonlinear vs driven PSS, G2 pattern). Band derivation
    // (PSS backward Euler, N = 2000): h = T/2000 = 5e-7 s; the output
    // linear time constant (R1||R2)*C = 5e-5 s gives h/tau = 1e-2
    // exactly as in the single-tone G2 derivation above, so against
    // a ~0.25 V output swing the BE error is ~2.5e-3 before the
    // customary factor of a few for the diode shortening the
    // effective tau near conduction peaks: the asserted band is the
    // G2 `1e-2`. The commensurate tones do not change tau or h.
    // CONTINUATION OBSERVED HERE: stages H=1,2 are undriven at the
    // k=3 block (rhs_prefix staging), so the 3*fc drive pops in at
    // stage 3 from a zero-harmonic seed; convergence within the
    // default budget is asserted via newton_iterations and the
    // printed residual/tail record it.
    const BAND: f64 = 1.0e-2;
    let (circuit, period) = two_tone_diode_detector(false);
    let hb10 = circuit
        .harmonic_balance(&hb_options(period, 10), AccuracyMode::Liberal)
        .unwrap();
    println!(
        "two-tone diode HB10: newton={} residual={:e} tail={:e}",
        hb10.newton_iterations, hb10.residual_ratio, hb10.tail_ratio
    );
    assert!(hb10.residual_ratio <= 1.0, "{hb10:?}");
    assert!(hb10.tail_ratio <= 1.0, "{hb10:?}");
    assert!(
        (1..=25).contains(&hb10.newton_iterations),
        "newton {} outside the cold-start budget",
        hb10.newton_iterations
    );
    let coeffs10 = trace_coefficients(&hb10, "out");
    for k in 1..=10usize {
        println!(
            "two-tone diode HB10 out k={k}: cos={:e} sin={:e} mag={:e}",
            coeffs10[2 * k - 1],
            coeffs10[2 * k],
            coeffs10[2 * k - 1].hypot(coeffs10[2 * k])
        );
    }
    // Both impressed tones must be present well above the solver
    // noise (measured k=2/k=3 magnitudes ~5.9e-2/3.4e-2 on the
    // recorded run, printed above): a fixture exercising only one
    // tone would fail here. Their second-order difference product
    // at k=1 is weaker (amplitude product 0.15*0.10 through the
    // diode curvature, ~2.7e-3 measured), asserted at 1e-3.
    for (k, floor) in [(1usize, 1.0e-3), (2, 0.01), (3, 0.01)] {
        let mag = coeffs10[2 * k - 1].hypot(coeffs10[2 * k]);
        assert!(
            mag > floor,
            "k={k} output magnitude {mag:e} below {floor:e}"
        );
    }
    // The input node is exactly the stamped two-tone sum.
    let omega0 = 2.0 * std::f64::consts::PI / period;
    let mut worst_in = 0.0f64;
    for (index, &t) in hb10.times.iter().enumerate() {
        let exact_in = 1.0 + 0.15 * (2.0 * omega0 * t).sin() + 0.1 * (3.0 * omega0 * t).sin();
        let input = hb10.trace("in").unwrap()[index];
        worst_in = worst_in.max((input - exact_in).abs());
    }
    println!("two-tone diode: HB input-node worst err vs analytic sum = {worst_in:e}");
    assert!(worst_in <= 1e-9, "input node err {worst_in:e}");

    let pss_options = PssOptions {
        period,
        time_step: period / 2000.0,
        ..PssOptions::default()
    };
    let pss = circuit
        .periodic_steady_state(&pss_options, AccuracyMode::Moderate)
        .unwrap();
    println!(
        "two-tone diode PSS: shooting={} evals={} residual={:e}",
        pss.shooting_iterations, pss.period_evaluations, pss.residual_ratio
    );
    assert!(pss.residual_ratio <= 1.0, "{pss:?}");
    let pss_out = pss.trace("out").unwrap();
    let mut worst = 0.0f64;
    let mut worst_t = 0.0f64;
    for (index, &t) in pss.times.iter().enumerate() {
        let diff = (eval_coefficients(&coeffs10, period, t) - pss_out[index]).abs();
        if diff > worst {
            worst = diff;
            worst_t = t;
        }
    }
    println!("two-tone diode: HB10 vs PSS sup diff = {worst:e} at t={worst_t:e} (band {BAND:e})");
    assert!(
        worst <= BAND,
        "HB vs PSS sup diff {worst:e} at t={worst_t:e}"
    );
}

#[test]
fn pac_on_two_tone_hb_trajectory_matches_pss_trajectory() {
    // Gate 3 (PAC-on-HB vs PAC-on-PSS, `pac_pss_trajectory` pattern,
    // magnitude-only because the two trajectories' phase origins
    // need not coincide). Derived band per sideband k:
    //   B_k = step_k + trunc_k + tol_k
    // step_k = | |PAC_PSS10(N=4000)| - |PAC_PSS10(N=2000)| | is the
    // first-order backward-Euler trajectory error at N=4000
    // (error_N ~ C/N, so the doubling difference equals the N=4000
    // error); trunc_k = | |PAC_PSS10(N=4000)| - |PAC_PSS5(N=4000)| |
    // is the H=5->10 tape-truncation allowance on the same PSS
    // trajectory (the S6c pattern for a trajectory HB cannot use at
    // H=5 here); tol_k = 2e-3 * max(|HB|, |PSS|) allows the Liberal
    // (reltol 1e-3) HB-trajectory tolerance propagated into the
    // linearized sidebands at twice the relative order. The gate
    // compares PAC_HB(H=10, Liberal) against PAC_PSS(H=10, N=4000,
    // Moderate) at k=-2..=2; every k=-5..=5 component is printed.
    let (circuit, period) = two_tone_diode_detector(true);
    let input_frequency = 1_125.0f64;
    let pac_options = |harmonics: usize| PacOptions {
        period,
        harmonics,
        input_source: "IPROBE".to_string(),
        input_frequencies: vec![input_frequency],
    };
    let hb = circuit
        .periodic_ac(&pac_options(10), AccuracyMode::Liberal)
        .unwrap();
    println!(
        "two-tone PAC HB10: samples={} residual={:e} hb_newton={} traj={:?} phase={:e}",
        hb.samples_per_period,
        hb.residual_ratio,
        hb.hb_newton_iterations,
        hb.trajectory,
        hb.trajectory_phase_time
    );
    assert!(hb.residual_ratio <= 1.0, "{hb:?}");
    assert_eq!(hb.trajectory, PacTrajectory::Hb);
    let run_pss = |harmonics: usize, steps: usize| {
        let sol = circuit
            .periodic_ac_with_trajectory(
                &pac_options(harmonics),
                PacTrajectory::Pss {
                    steps_per_period: steps,
                },
                AccuracyMode::Moderate,
            )
            .unwrap();
        println!(
            "two-tone PAC PSS H={harmonics} N={steps}: samples={} residual={:e} \
             shooting={} pss_evals={} pss_residual={:e} phase={:e}",
            sol.samples_per_period,
            sol.residual_ratio,
            sol.hb_newton_iterations,
            sol.pss_period_evaluations,
            sol.hb_residual_ratio,
            sol.trajectory_phase_time
        );
        assert!(sol.residual_ratio <= 1.0, "{sol:?}");
        sol
    };
    let pss10_4000 = run_pss(10, 4_000);
    let pss10_2000 = run_pss(10, 2_000);
    let pss5_4000 = run_pss(5, 4_000);
    for k in -5i32..=5 {
        let hb_v = hb.value_at(0, k, "out").unwrap();
        let pss_v = pss10_4000.value_at(0, k, "out").unwrap();
        let pss_lo = pss10_2000.value_at(0, k, "out").unwrap();
        let pss_h5 = pss5_4000.value_at(0, k, "out").unwrap();
        let step = (pss_v.magnitude() - pss_lo.magnitude()).abs();
        let trunc = (pss_v.magnitude() - pss_h5.magnitude()).abs();
        let tol = 2.0e-3 * hb_v.magnitude().max(pss_v.magnitude());
        let band = step + trunc + tol;
        let diff = (hb_v.magnitude() - pss_v.magnitude()).abs();
        println!(
            "two-tone PAC k={k}: |HB|={:e} |PSS4000|={:e} magdiff={diff:e} \
             step={step:e} trunc={trunc:e} tol={tol:e} band={band:e} diff/band={:e}",
            hb_v.magnitude(),
            pss_v.magnitude(),
            diff / band
        );
        assert!(hb_v.re.is_finite() && hb_v.im.is_finite(), "k={k} finite");
        if (-2..=2).contains(&k) {
            assert!(
                diff <= band,
                "k={k}: |PAC_HB| vs |PAC_PSS| magdiff {diff:e} over derived band {band:e}"
            );
        }
    }
}

#[test]
fn commensurate_named_rejections_are_named() {
    // Gate 4: non-integer ratio (1.5*fc and irrational-ish 1.3*fc),
    // k_s > H, and the unchanged caps. Exact refusal strings are
    // printed by `expect_hb_rejection` (verbatim in the test log).
    let valid = hb_options(1.0e-3, 5);
    let make = |name: &str, frequency: f64| {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            name,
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
        circuit.resistor("R1", input, ground, 1_000.0);
        circuit
    };
    expect_hb_rejection(
        &make("VSX", 1.5e3),
        &valid,
        &[
            "not commensurate",
            "non-commensurate",
            "QPSS deferred",
            "integer multiple",
            "VSX",
            "1.5e3",
        ],
    );
    expect_hb_rejection(
        &make("VSY", 1.3e3),
        &valid,
        &["not commensurate", "VSY", "1.3e3", "QPSS deferred"],
    );
    // k_s = 6 > H = 5, and k_s = 11 > H = 10 at the cap.
    expect_hb_rejection(
        &make("VSZ", 6.0e3),
        &valid,
        &["harmonic 6", "H = 5", "increase harmonics", "VSZ", "6e3"],
    );
    expect_hb_rejection(
        &make("VSW", 11.0e3),
        &hb_options(1.0e-3, 10),
        &["harmonic 11", "H = 10", "increase harmonics", "VSW"],
    );
    // Unchanged harmonic caps.
    let circuit = make("VOK", 1.0e3);
    let period = 1.0e-3;
    expect_hb_rejection(
        &circuit,
        &hb_options(period, 0),
        &["harmonics must be between 1 and 10", "got 0"],
    );
    expect_hb_rejection(
        &circuit,
        &hb_options(period, 11),
        &["harmonics must be between 1 and 10", "got 11"],
    );
    // Unchanged block cap (2H+1)*n <= 900: a 50-node chain at H=10
    // has n = 51 unknowns, block 21*51 = 1071 > 900.
    let mut big = Circuit::new();
    let nodes: Vec<usize> = (0..50).map(|i| big.node(&format!("n{i}"))).collect();
    let ground = big.ground();
    big.voltage_waveform(
        "VBB",
        nodes[0],
        ground,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 1.0,
            frequency: 1.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    for i in 0..49 {
        big.resistor(&format!("R{i}"), nodes[i], nodes[i + 1], 1_000.0);
    }
    big.resistor("RLAST", nodes[49], ground, 1_000.0);
    expect_hb_rejection(&big, &hb_options(1.0e-3, 10), &["block cap", "900"]);
}

/// [`diode_detector`] shape with a caller-supplied diode card, for the
/// invalid-card gates below appended to this file.
fn diode_detector_with_model(model: DiodeModel) -> (Circuit, f64) {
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
    circuit.diode("D1", output, ground, model);
    circuit.resistor("R2", output, ground, 1_000.0);
    circuit.capacitor("C1", output, ground, 1.0e-7);
    (circuit, 1.0e-3)
}

#[test]
fn hb_refuses_invalid_diode_card_by_name() {
    // A hand-built invalid diode card (the infallible `Circuit::diode`
    // builder accepts it) must be refused by name at HB entry, never
    // reach the diode evaluator's exponential clamp as a panic.
    for (label, model, needle) in [
        (
            "emission=-1",
            DiodeModel {
                emission: -1.0,
                ..DiodeModel::default()
            },
            "diode 'D1' has an invalid card: diode model emission \
             coefficient N must be finite and positive, got -1",
        ),
        (
            "IS=0",
            DiodeModel {
                saturation_current: 0.0,
                ..DiodeModel::default()
            },
            "diode 'D1' has an invalid card: diode model saturation \
             current IS must be finite and positive, got 0",
        ),
    ] {
        let (circuit, period) = diode_detector_with_model(model);
        let error = circuit
            .harmonic_balance(&hb_options(period, 2), AccuracyMode::Moderate)
            .unwrap_err();
        println!("HB invalid diode card {label}: {error}");
        assert!(
            error.to_string().contains(needle),
            "HB {label} must name the invalid card {needle:?}, got: {error}"
        );
    }
}

#[test]
fn pnoise_via_hb_refuses_invalid_diode_card_by_name() {
    // PNoise about the HB trajectory inherits the same HB-entry guard:
    // the trajectory solve is the first consumer of the card, and the
    // per-sample intensity seam must never evaluate it unguarded.
    for (label, model, needle) in [
        (
            "emission=-1",
            DiodeModel {
                emission: -1.0,
                ..DiodeModel::default()
            },
            "diode 'D1' has an invalid card: diode model emission \
             coefficient N must be finite and positive, got -1",
        ),
        (
            "IS=0",
            DiodeModel {
                saturation_current: 0.0,
                ..DiodeModel::default()
            },
            "diode 'D1' has an invalid card: diode model saturation \
             current IS must be finite and positive, got 0",
        ),
    ] {
        let (circuit, period) = diode_detector_with_model(model);
        let options = icstudio_spice::PnoiseOptions {
            period,
            harmonics: 2,
            output_node: "out".to_string(),
            output_frequencies: vec![1_700.0],
            noise: icstudio_spice::NoiseParameters::default(),
            input_source: None,
            conversion_sideband: 0,
        };
        let error = circuit
            .periodic_noise(&options, AccuracyMode::Moderate)
            .unwrap_err();
        println!("PNoise/HB invalid diode card {label}: {error}");
        assert!(
            error.to_string().contains(needle),
            "PNoise {label} must name the invalid card {needle:?}, got: {error}"
        );
    }
}
