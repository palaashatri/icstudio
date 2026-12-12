//! Harmonic balance: analytic linear fixtures (RC, RL, current-source
//! RC, delayed sine), a sine-driven diode detector against driven
//! PSS, a bare Level-1 MOSFET stage against PSS, the named refusal
//! of an unbiased rectifier at the harmonic cap, and the named scope
//! rejections.
//!
//! Tolerance derivations are recorded at each assertion. HB is a
//! spectral method: for a linear single-tone circuit its solution is
//! exact at the retained harmonics up to the `GMIN` shunt and Newton
//! rounding (no time-stepping error), while the PSS reference carries
//! backward-Euler error `O(h)` (see tests/pss.rs).

use std::collections::BTreeMap;

use icstudio_models::{DeviceModel, DeviceModelPackage};
use icstudio_spice::{
    AccuracyMode, Circuit, Complex, DiodeModel, HbOptions, HbSolution, MosfetModel, PssOptions,
    Waveform, parse_verilog_a,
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

    // Sine frequency mismatch (2 kHz into a 1 ms period).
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
                frequency: 2.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", input, ground, 1_000.0);
        expect_hb_rejection(&circuit, &valid, &["does not match 1/period", "VS", "2e3"]);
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

    // BSIM4 element (demo card, as in tests/capacitance.rs).
    {
        let card = match DeviceModelPackage::open_demo_bsim4().device("nmos") {
            Some(DeviceModel::Bsim4(card)) => *card,
            other => panic!("open_demo_bsim4 must declare an nmos card: {other:?}"),
        };
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, 1.8);
        circuit.voltage_waveform(
            "VS",
            input,
            ground,
            Waveform::Sine {
                offset: 0.9,
                amplitude: 0.1,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("RD", vdd, output, 10_000.0);
        circuit.bsim4_mosfet("M1", output, input, ground, ground, card);
        expect_hb_rejection(&circuit, &valid, &["BSIM4", "M1"]);
    }

    // Capacitance-bearing Level-1 MOSFET (demo capacitances).
    {
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, 1.8);
        circuit.voltage_waveform(
            "VS",
            input,
            ground,
            Waveform::Sine {
                offset: 0.9,
                amplitude: 0.1,
                frequency: 1.0e3,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("RD", vdd, output, 2_000.0);
        circuit.mosfet(
            "M1",
            output,
            input,
            ground,
            ground,
            10.0e-6,
            1.0e-6,
            MosfetModel::nmos(0.4, 2.0e-4).with_demo_capacitances(),
        );
        expect_hb_rejection(&circuit, &valid, &["Level-1 MOSFET", "M1", "capacitances"]);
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
