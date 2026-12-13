//! Analytic acceptance tests for noise analysis: Johnson-Nyquist resistor
//! noise, RC shaping and `kT/C` integration, MOSFET thermal noise versus
//! `gm`, the 1/f slope of flicker noise, and input referral.

use icstudio_models::{DeviceModel, DeviceModelPackage};
use icstudio_spice::{Circuit, Complex, DiodeModel, MosfetModel, NoiseParameters};

/// Nominal temperature of the reference engine (K).
const TEMPERATURE: f64 = 300.15;
/// Boltzmann constant (J/K).
const BOLTZMANN: f64 = 1.380_649e-23;
/// Elementary charge (C, exact SI).
const ELECTRON_CHARGE: f64 = 1.602_176_634e-19;

fn relative(actual: f64, expected: f64) -> f64 {
    (actual - expected).abs() / expected.abs().max(1e-30)
}

/// A resistor-loaded common-source stage: `VDD` at `vdd`, `VIN` at the gate,
/// `RD` from `vdd` to `out`, and a Level-1 NMOS driver with no channel-length
/// modulation (so the drain output impedance is exactly `RD`).
fn common_source(gate_bias: f64, supply: f64, load: f64) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, supply);
    circuit.voltage_source_ac("VIN", input, ground, gate_bias, Complex::real(1.0));
    circuit.resistor("RD", vdd, output, load);
    let driver = MosfetModel {
        lambda: 0.0,
        gamma: 0.0,
        ..MosfetModel::nmos(0.4, 1.0e-3)
    };
    circuit.mosfet("M1", output, input, ground, ground, 10.0, 1.0, driver);
    circuit
}

/// [`common_source`] with per-device flicker card overrides on the
/// single driver (the card fields under test in this file).
fn common_source_with_flicker(
    gate_bias: f64,
    supply: f64,
    load: f64,
    flicker_kf: Option<f64>,
    flicker_af: Option<f64>,
) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, supply);
    circuit.voltage_source_ac("VIN", input, ground, gate_bias, Complex::real(1.0));
    circuit.resistor("RD", vdd, output, load);
    let driver = MosfetModel {
        lambda: 0.0,
        gamma: 0.0,
        flicker_kf,
        flicker_af,
        ..MosfetModel::nmos(0.4, 1.0e-3)
    };
    circuit.mosfet("M1", output, input, ground, ground, 10.0, 1.0, driver);
    circuit
}

/// Two identical Level-1 drivers in parallel on the common drain
/// node (gate bias 0.6 V, 100 V rail, 1e5-ohm load, W/L = 10,
/// lambda = gamma = 0): each carries half the total current in
/// saturation (`beta = 1e-3 * 10 = 1e-2` A/V^2, overdrive 0.2 V,
/// `Id = 2e-4 A` per device; the analytic gate derives `Id`/`gm`
/// from the operating-point voltages in-test, not from these
/// numbers).
fn parallel_drivers(
    m1_flicker_kf: Option<f64>,
    m1_flicker_af: Option<f64>,
    m2_flicker_kf: Option<f64>,
    m2_flicker_af: Option<f64>,
) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 100.0);
    circuit.voltage_source_ac("VIN", input, ground, 0.6, Complex::real(1.0));
    circuit.resistor("RD", vdd, output, 1.0e5);
    let driver = |flicker_kf, flicker_af| MosfetModel {
        lambda: 0.0,
        gamma: 0.0,
        flicker_kf,
        flicker_af,
        ..MosfetModel::nmos(0.4, 1.0e-3)
    };
    circuit.mosfet(
        "M1",
        output,
        input,
        ground,
        ground,
        10.0,
        1.0,
        driver(m1_flicker_kf, m1_flicker_af),
    );
    circuit.mosfet(
        "M2",
        output,
        input,
        ground,
        ground,
        10.0,
        1.0,
        driver(m2_flicker_kf, m2_flicker_af),
    );
    circuit
}

#[test]
fn resistor_noise_matches_johnson_nyquist() {
    // A source resistance R1 loaded by R2: the noise at `out` is the thermal
    // noise of the parallel combination, 4kT(R1||R2).
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("VIN", input, ground, 0.0, Complex::real(1.0));
    circuit.resistor("R1", input, output, 1000.0);
    circuit.resistor("R2", output, ground, 1000.0);

    let result = circuit.noise("out", "VIN", 1.0, 1.0e6, 7).unwrap();
    let expected = 4.0 * BOLTZMANN * TEMPERATURE * 500.0;
    assert_eq!(result.frequencies.len(), 7);
    assert_eq!(result.output_density.len(), 7);
    for density in &result.output_density {
        assert!(
            relative(*density, expected) < 1e-3,
            "Johnson noise: expected {expected}, got {density}"
        );
    }
    // White noise is flat: every point carries the same density.
    let first = result.output_density[0];
    assert!(result.output_density.iter().all(|d| *d == first));
}

#[test]
fn rc_low_pass_shapes_the_spectrum_and_integrates_to_k_t_over_c() {
    let resistance = 1000.0;
    let capacitance = 1.0e-9;
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("VIN", input, ground, 0.0, Complex::real(1.0));
    circuit.resistor("R1", input, output, resistance);
    circuit.capacitor("C1", output, ground, capacitance);

    let result = circuit.noise("out", "VIN", 1.0, 1.0e9, 2000).unwrap();
    let tau = resistance * capacitance;
    for (frequency, density) in result.frequencies.iter().zip(&result.output_density) {
        let omega = 2.0 * std::f64::consts::PI * frequency;
        let expected =
            4.0 * BOLTZMANN * TEMPERATURE * resistance / (1.0 + (omega * tau) * (omega * tau));
        assert!(
            relative(*density, expected) < 1e-6,
            "RC shaping at {frequency} Hz: expected {expected}, got {density}"
        );
    }
    let expected_variance = BOLTZMANN * TEMPERATURE / capacitance;
    assert!(
        relative(result.integrated_output_variance, expected_variance) < 0.02,
        "kT/C: expected {expected_variance}, got {}",
        result.integrated_output_variance
    );
}

#[test]
fn mosfet_thermal_noise_scales_with_gm() {
    let load = 1.0e5;
    let supply = 100.0;
    let thermal = |gate_bias: f64| {
        let result = common_source(gate_bias, supply, load)
            .noise("out", "VIN", 1.0e3, 1.0e3, 1)
            .unwrap();
        // The load resistor alone contributes 4kT RD; the rest is the MOSFET.
        result.output_density[0] - 4.0 * BOLTZMANN * TEMPERATURE * load
    };
    let low = thermal(0.5); // overdrive 0.1 V
    let high = thermal(0.6); // overdrive 0.2 V, twice the gm
    assert!(low > 0.0 && high > 0.0);
    assert!(
        relative(high, 2.0 * low) < 1e-6,
        "thermal noise must scale with gm: {low} -> {high}"
    );
}

#[test]
fn flicker_noise_falls_as_one_over_f() {
    let circuit = common_source(0.6, 100.0, 1.0e5);
    let parameters = NoiseParameters {
        flicker_kf: 1.0e-6,
        flicker_af: 1.0,
        ..NoiseParameters::default()
    };
    let result = circuit
        .noise_with_parameters("out", "VIN", 1.0, 10.0, 11, &parameters)
        .unwrap();
    let first = result.output_density.first().copied().unwrap();
    let last = result.output_density.last().copied().unwrap();
    let slope = (last / first).ln() / 10.0_f64.ln();
    assert!(
        (slope + 1.0).abs() < 0.01,
        "flicker slope over one decade: expected -1, got {slope}"
    );
}

#[test]
fn af_negative_with_kf_rejected_by_name_on_mosfet_and_resistor_fixtures() {
    // OP mirror of the PNoise named rejection: AF < 0 with KF > 0
    // refused at OP-noise entry on a conducting MOSFET (|Id|^AF
    // finite but unbounded/inverted as Id -> 0) and on a
    // resistor-only circuit (parameter-bound refusal, before any
    // source is stamped). KF*|Id|^AF would be singular (infinite)
    // at Id = 0 (pre-change probe: off device, densities = inf).
    let parameters = NoiseParameters {
        flicker_kf: 1.0e-6,
        flicker_af: -1.0,
        ..NoiseParameters::default()
    };
    let error = common_source(0.6, 100.0, 1.0e5)
        .noise_with_parameters("out", "VIN", 1.0, 1.0e3, 3, &parameters)
        .expect_err("AF<0 with KF>0 must be refused by name (MOSFET fixture)");
    let message = error.to_string();
    println!("OP AF<0+KF>0 rejection (MOSFET): {message}");
    assert!(
        message.contains("OP noise flicker AF is negative (-1)"),
        "{message}"
    );
    assert!(message.contains("with KF > 0 (0.000001)"), "{message}");
    assert!(message.contains("KF*|Id|^AF"), "{message}");
    assert!(message.contains("Id = 0"), "{message}");
    assert!(message.contains("set KF = 0"), "{message}");
    assert!(message.contains("AF >= 0"), "{message}");

    // Resistor-only fixture: same entry refusal (no MOSFET needed).
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("VIN", input, ground, 0.0, Complex::real(1.0));
    circuit.resistor("R1", input, output, 1000.0);
    circuit.resistor("R2", output, ground, 1000.0);
    let error = circuit
        .noise_with_parameters("out", "VIN", 1.0, 1.0e3, 3, &parameters)
        .expect_err("AF<0 with KF>0 must be refused by name (resistor fixture)");
    let message = error.to_string();
    println!("OP AF<0+KF>0 rejection (resistor): {message}");
    assert!(
        message.contains("OP noise flicker AF is negative (-1)"),
        "{message}"
    );

    // The default-parameter entry (Circuit::noise, also the
    // simulate Noise arm's path) is unaffected: AF = 1 by default.
    let result = common_source(0.6, 100.0, 1.0e5)
        .noise("out", "VIN", 1.0e3, 1.0e3, 1)
        .unwrap();
    assert!(result.output_density[0].is_finite() && result.output_density[0] > 0.0);
}

#[test]
fn kf_zero_af_negative_is_exact_legacy_thermal_only() {
    // KF == 0 with AF < 0 stays admitted and byte-identical:
    // flicker_density returns 0.0 before any powf, so AF is inert.
    // Recorded pre-change density for this fixture (common_source
    // 0.6 V / 100 V / 1e5 ohm, 1 kHz, KF = 0): measured before this
    // change; the AF = 1 KF = 0 run must match it bit-for-bit too.
    let recorded = 2.2267189910939988e-13_f64;
    let circuit = common_source(0.6, 100.0, 1.0e5);
    let off = NoiseParameters {
        flicker_kf: 0.0,
        flicker_af: -1.0,
        ..NoiseParameters::default()
    };
    let result = circuit
        .noise_with_parameters("out", "VIN", 1.0e3, 1.0e3, 1, &off)
        .unwrap();
    assert!(result.output_density[0].is_finite());
    assert_eq!(
        result.output_density[0], recorded,
        "KF=0 AF<0 must reproduce the exact pre-change thermal-only density"
    );
    let inert = NoiseParameters {
        flicker_kf: 0.0,
        flicker_af: 1.0,
        ..off
    };
    let reference = circuit
        .noise_with_parameters("out", "VIN", 1.0e3, 1.0e3, 1, &inert)
        .unwrap();
    assert_eq!(reference.output_density, result.output_density);
}

#[test]
fn af_zero_with_kf_is_valid_finite_flicker_floor() {
    // AF = 0 with KF > 0: numerator KF/(Cox L^2) independent of Id,
    // still 1/f in frequency. Finite at 1 Hz and 1 kHz with the
    // exact 1000x ratio; recorded pre-change 1 kHz density pinned.
    let circuit = common_source(0.6, 100.0, 1.0e5);
    let parameters = NoiseParameters {
        flicker_kf: 1.0e-6,
        flicker_af: 0.0,
        ..NoiseParameters::default()
    };
    let low = circuit
        .noise_with_parameters("out", "VIN", 1.0, 1.0, 1, &parameters)
        .unwrap();
    let high = circuit
        .noise_with_parameters("out", "VIN", 1.0e3, 1.0e3, 1, &parameters)
        .unwrap();
    assert!(low.output_density[0].is_finite() && low.output_density[0] > 0.0);
    assert!(high.output_density[0].is_finite() && high.output_density[0] > 0.0);
    assert_eq!(high.output_density[0], 579.1841371143687_f64);
    assert!(
        relative(low.output_density[0] / high.output_density[0], 1000.0) < 1e-9,
        "AF=0 flicker must still fall as 1/f: {} -> {}",
        low.output_density[0],
        high.output_density[0]
    );
}

#[test]
fn input_referred_noise_is_output_over_gain_squared() {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 2.0);
    circuit.voltage_source_ac("VIN", input, ground, 0.7, Complex::real(1.0));
    circuit.resistor("RD", vdd, output, 20_000.0);
    circuit.capacitor("CL", output, ground, 1.0e-12);
    let driver = MosfetModel {
        lambda: 0.02,
        gamma: 0.0,
        ..MosfetModel::nmos(0.4, 1.0e-3)
    };
    circuit.mosfet("M1", output, input, ground, ground, 10.0, 1.0, driver);

    let result = circuit.noise("out", "VIN", 10.0, 1.0e8, 25).unwrap();
    for ((frequency, output), referred) in result
        .frequencies
        .iter()
        .zip(&result.output_density)
        .zip(&result.input_referred)
    {
        let gain = circuit
            .ac(*frequency)
            .unwrap()
            .voltage("out")
            .unwrap()
            .abs_squared();
        assert!(gain > 0.0);
        assert!(
            relative(*referred, output / gain) < 1e-9,
            "input referral at {frequency} Hz: {} vs {}",
            referred,
            output / gain
        );
    }
}

// ---------------------------------------------------------------------
// Diode shot + thermal noise: `S = 2 q |Id| + 4 k T gd` (A^2/Hz).
//
// Closed forms below are derived in-test from the `DiodeModel` fields
// only (uncapped Shockley law for the `xti = 0` fixtures):
// `Id = Is (exp(vd / (N Vt)) - 1)`, `gd = Is / (N Vt) exp(vd / (N Vt))`,
// valid for `-100 N Vt < vd < vcrit` with
// `vcrit = N Vt ln(N Vt / (sqrt(2) Is))` (asserted at every bias).
// The engine evaluator is never called to build an expectation.
// ---------------------------------------------------------------------

fn diode_vcrit(model: &DiodeModel) -> f64 {
    let vt = model.emission * model.thermal_voltage;
    vt * (vt / (2.0_f64.sqrt() * model.saturation_current)).ln()
}

fn diode_closed_form(model: &DiodeModel, vd: f64) -> (f64, f64) {
    assert_eq!(model.xti, 0.0, "fixtures keep Is temperature-independent");
    let vt = model.emission * model.thermal_voltage;
    assert!(
        vd > -100.0 * vt && vd < diode_vcrit(model),
        "closed form gated to the uncapped region: vd={vd:e} vcrit={:e}",
        diode_vcrit(model)
    );
    let exponential = (vd / vt).exp();
    (
        model.saturation_current * (exponential - 1.0),
        model.saturation_current / vt * exponential,
    )
}

/// Bias resistor + diode-to-ground fixture: `VIN` (the noise gain
/// reference, at `bias`) -> `R1` -> `out`, diode `out` -> ground.
/// Small-signal (output node, `in` AC-grounded by the ideal source):
/// total conductance at `out` is `1/R1 + gd`, so either current source
/// (the resistor's own, or the diode's anode->cathode) reaches `out`
/// with `|Z| = 1 / (1/R1 + gd)`, and the expected density is
/// `|Z|^2 (4 k T / R1 + S_diode)` -- derived here, not via engine AC.
fn diode_to_ground(model: DiodeModel, resistance: f64, bias: f64) -> (Circuit, usize) {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("VIN", input, ground, bias, Complex::real(1.0));
    circuit.resistor("R1", input, output, resistance);
    circuit.diode("D1", output, ground, model);
    (circuit, output)
}

fn expected_diode_density(model: &DiodeModel, resistance: f64, vd: f64) -> (f64, f64, f64, f64) {
    let (current, conductance) = diode_closed_form(model, vd);
    let diode_psd =
        2.0 * ELECTRON_CHARGE * current.abs() + 4.0 * BOLTZMANN * TEMPERATURE * conductance;
    let transfer = 1.0 / (1.0 / resistance + conductance);
    let expected = transfer * transfer * (4.0 * BOLTZMANN * TEMPERATURE / resistance + diode_psd);
    (expected, current, conductance, diode_psd)
}

/// Scalar KCL solve `(bias - vd)/R = Id(vd)` by bisection (monotone),
/// independent of the engine operating-point solver.
fn solve_diode_bias(model: &DiodeModel, resistance: f64, bias: f64, lo: f64, hi: f64) -> f64 {
    let residual = |vd: f64| (bias - vd) / resistance - diode_closed_form(model, vd).0;
    assert!(
        residual(lo) > 0.0 && residual(hi) < 0.0,
        "bisection bracket [{lo:e}, {hi:e}] does not straddle the bias point"
    );
    let (mut lo, mut hi) = (lo, hi);
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if residual(mid) > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

#[test]
fn diode_zero_bias_noise_matches_4kt_g0_closed_form() {
    // Zero-bias limit: Id = 0, so the shot term vanishes and
    // S = 4 k T g0 with g0 = Is / (N Vt) derived here from the model
    // fields (xti = 0 fixture, so Is is the field value at any T).
    // Is = 1e-4 makes g0 = 3.87e-3 S comparable to 1/R1 = 1e-3 S, so
    // the diode term carries most of the output density and omitting
    // it would fail this gate by ~1e5x the tolerance band.
    let model = DiodeModel {
        saturation_current: 1.0e-4,
        ..DiodeModel::default()
    };
    let resistance = 1_000.0;
    let (circuit, output) = diode_to_ground(model, resistance, 0.0);
    let op = circuit.operating_point().unwrap();
    let vd_op = op.voltage_at(output);
    println!("diode zero-bias: OP vd = {vd_op:e} (expect 0)");
    assert!(
        vd_op.abs() < 1e-9,
        "zero-bias fixture must sit at vd=0: {vd_op:e}"
    );

    let g0 = model.saturation_current / (model.emission * model.thermal_voltage);
    let diode_psd = 4.0 * BOLTZMANN * TEMPERATURE * g0; // Id = 0: no shot term
    let transfer = 1.0 / (1.0 / resistance + g0);
    let expected = transfer * transfer * (4.0 * BOLTZMANN * TEMPERATURE / resistance + diode_psd);
    let diode_fraction = diode_psd / (4.0 * BOLTZMANN * TEMPERATURE / resistance + diode_psd);
    println!(
        "diode zero-bias: g0={g0:e} S_diode={diode_psd:e} diode_fraction={diode_fraction:e} \
         expected={expected:e}"
    );
    assert!(diode_fraction > 0.5, "fixture must be diode-dominated");

    let result = circuit.noise("out", "VIN", 1.0e3, 1.0e3, 1).unwrap();
    let actual = result.output_density[0];
    println!(
        "diode zero-bias: actual={actual:e} rel_dev={:e}",
        relative(actual, expected)
    );
    assert!(
        relative(actual, expected) < 1e-6,
        "zero-bias diode noise: expected {expected:e} (4kT g0 closed form), got {actual:e}"
    );
}

#[test]
fn diode_forward_bias_noise_matches_shot_plus_thermal() {
    // Forward bias at a target vd = 0.5 V, below vcrit = 0.7299 V for
    // the default card (asserted). The bias source is set from the
    // in-test closed-form current at the target so the operating
    // point lands on it; the expectation then uses the in-test scalar
    // KCL solution (bisection), cross-checked against the engine OP.
    let model = DiodeModel::default();
    let resistance = 100_000.0;
    let vd_target = 0.5;
    let vcrit = diode_vcrit(&model);
    assert!(
        vd_target < vcrit,
        "forward gate must stay below the evaluator cap: vd={vd_target} vcrit={vcrit:e}"
    );
    let (i_target, _) = diode_closed_form(&model, vd_target);
    let bias = vd_target + i_target * resistance;
    let (circuit, output) = diode_to_ground(model, resistance, bias);

    let vd = solve_diode_bias(&model, resistance, bias, -1.0, 0.7);
    let vd_op = circuit.operating_point().unwrap().voltage_at(output);
    let (expected, current, conductance, diode_psd) =
        expected_diode_density(&model, resistance, vd);
    let shot = 2.0 * ELECTRON_CHARGE * current.abs();
    let thermal = 4.0 * BOLTZMANN * TEMPERATURE * conductance;
    println!(
        "diode forward: bias={bias:e} vd_kcl={vd:e} vd_op={vd_op:e} vcrit={vcrit:e} \
         Id={current:e} gd={conductance:e} shot={shot:e} thermal={thermal:e} \
         shot_frac={:e} expected={expected:e}",
        shot / diode_psd
    );
    assert!(
        (vd_op - vd).abs() < 1e-6,
        "engine OP vd {vd_op:e} vs in-test KCL vd {vd:e}"
    );
    assert!(
        shot / diode_psd > 0.1 && thermal / diode_psd > 0.1,
        "both shot and thermal terms must be exercised at this bias"
    );

    // White only (diode flicker is not modeled): density is flat.
    for frequency in [1.0e3, 1.0e6] {
        let result = circuit
            .noise("out", "VIN", frequency, frequency, 1)
            .unwrap();
        let actual = result.output_density[0];
        println!(
            "diode forward f={frequency:e}: actual={actual:e} rel_dev={:e}",
            relative(actual, expected)
        );
        assert!(
            relative(actual, expected) < 1e-6,
            "forward diode noise at {frequency} Hz: expected {expected:e}, got {actual:e}"
        );
    }
}

#[test]
fn diode_reverse_bias_noise_is_the_shot_floor() {
    // Reverse bias: |Id| saturates at Is and gd -> ~0, so
    // S -> 2 q Is (shot), with the exact closed-form value gated.
    // Is = 1e-5 with R1 = 1e3 makes the diode shot term ~16% of the
    // total output density, so omitting it fails by ~1e5x the band.
    let model = DiodeModel {
        saturation_current: 1.0e-5,
        ..DiodeModel::default()
    };
    let resistance = 1_000.0;
    let bias = -0.5;
    let (circuit, output) = diode_to_ground(model, resistance, bias);
    let vd = solve_diode_bias(&model, resistance, bias, -1.0, 0.1);
    let vd_op = circuit.operating_point().unwrap().voltage_at(output);
    let (expected, current, conductance, diode_psd) =
        expected_diode_density(&model, resistance, vd);
    let shot = 2.0 * ELECTRON_CHARGE * current.abs();
    let thermal = 4.0 * BOLTZMANN * TEMPERATURE * conductance;
    let resistor_psd = 4.0 * BOLTZMANN * TEMPERATURE / resistance;
    println!(
        "diode reverse: vd_kcl={vd:e} vd_op={vd_op:e} Id={current:e} gd={conductance:e} \
         shot={shot:e} thermal={thermal:e} shot_frac_of_diode={:e} \
         diode_frac_of_total={:e} expected={expected:e}",
        shot / diode_psd,
        diode_psd / (resistor_psd + diode_psd)
    );
    assert!(
        (vd_op - vd).abs() < 1e-6,
        "engine OP vd {vd_op:e} vs in-test KCL vd {vd:e}"
    );
    assert!(
        relative(current.abs(), model.saturation_current) < 1e-6,
        "reverse current must sit at the saturation floor: {current:e}"
    );
    assert!(
        shot / diode_psd > 1.0 - 1e-6,
        "reverse diode PSD must be shot-dominated: shot fraction {:e}",
        shot / diode_psd
    );
    assert!(
        diode_psd / (resistor_psd + diode_psd) > 0.05,
        "fixture must resolve the diode shot term against the resistor noise"
    );

    let result = circuit.noise("out", "VIN", 1.0e3, 1.0e3, 1).unwrap();
    let actual = result.output_density[0];
    println!(
        "diode reverse: actual={actual:e} rel_dev={:e} (2qIs floor = {:e})",
        relative(actual, expected),
        2.0 * ELECTRON_CHARGE * model.saturation_current
    );
    assert!(
        relative(actual, expected) < 1e-6,
        "reverse diode noise: expected {expected:e}, got {actual:e}"
    );
}

// ---------------------------------------------------------------------
// Per-device flicker card overrides (`flicker_kf`/`flicker_af`).
// ---------------------------------------------------------------------

#[test]
fn flicker_card_none_vs_some_global_is_bit_identical_op() {
    // Gate 1 (OP half): a card carrying Some(global KF), Some(global
    // AF) must reproduce the no-card (None/None) densities
    // bit-for-bit -- the resolver substitutes value-identical
    // copies, so every density operation is unchanged.
    let parameters = NoiseParameters {
        flicker_kf: 1.0e-6,
        flicker_af: 1.0,
        ..NoiseParameters::default()
    };
    let reference = common_source_with_flicker(0.6, 100.0, 1.0e5, None, None)
        .noise_with_parameters("out", "VIN", 100.0, 1.0e4, 5, &parameters)
        .unwrap();
    let card = common_source_with_flicker(
        0.6,
        100.0,
        1.0e5,
        Some(parameters.flicker_kf),
        Some(parameters.flicker_af),
    )
    .noise_with_parameters("out", "VIN", 100.0, 1.0e4, 5, &parameters)
    .unwrap();
    println!(
        "card-vs-global OP bit-identical: output={} input_referred={} integrated: {} vs {}",
        reference.output_density == card.output_density,
        reference.input_referred == card.input_referred,
        reference.integrated_output_variance,
        card.integrated_output_variance
    );
    for (index, density) in card.output_density.iter().enumerate() {
        println!(
            "  f={:e}: none={:e} some={density:e}",
            reference.frequencies[index], reference.output_density[index]
        );
    }
    assert_eq!(card.output_density, reference.output_density);
    assert_eq!(card.input_referred, reference.input_referred);
    assert_eq!(
        card.integrated_output_variance,
        reference.integrated_output_variance
    );
    assert_eq!(
        card.integrated_input_variance,
        reference.integrated_input_variance
    );
}

#[test]
fn flicker_card_kf0_pin_is_bit_identical_to_global_kf0_op() {
    // Gate 2 (OP half): card Some(0.0) under a global KF > 0 is
    // exactly the global-KF=0 thermal-only density (the mirror of
    // the PNoise KF=0 pin pattern in tests/pnoise.rs).
    let global_on = NoiseParameters {
        flicker_kf: 1.0e-6,
        flicker_af: 1.0,
        ..NoiseParameters::default()
    };
    let global_off = NoiseParameters {
        flicker_kf: 0.0,
        ..global_on
    };
    let pinned = common_source_with_flicker(0.6, 100.0, 1.0e5, Some(0.0), None)
        .noise_with_parameters("out", "VIN", 100.0, 1.0e4, 5, &global_on)
        .unwrap();
    let thermal = common_source_with_flicker(0.6, 100.0, 1.0e5, None, None)
        .noise_with_parameters("out", "VIN", 100.0, 1.0e4, 5, &global_off)
        .unwrap();
    println!(
        "KF0 pin OP bit-identical: output={} input_referred={}",
        pinned.output_density == thermal.output_density,
        pinned.input_referred == thermal.input_referred
    );
    for (index, density) in pinned.output_density.iter().enumerate() {
        println!(
            "  f={:e}: pinned={density:e} thermal={:e}",
            thermal.frequencies[index], thermal.output_density[index]
        );
    }
    assert_eq!(pinned.output_density, thermal.output_density);
    assert_eq!(pinned.input_referred, thermal.input_referred);
}

#[test]
fn flicker_card_override_matches_analytic_op_currents() {
    // Gate 3: two parallel Level-1 drivers, M1 card KF = 4x global
    // (AF falls back to the global 1), M2 None. The expectation is
    // derived in-test from the operating-point voltages with the
    // square-law saturation formulas (beta = 1e-2, lambda = 0,
    // gamma = 0): Id = beta/2 * Vov^2 per device (identical
    // devices). The gate is held by an ideal voltage source (AC
    // ground), so a drain-node current source sees only the
    // drain-node admittance 1/RD + gds with gds = 0 at lambda = 0:
    // transfer Z = RD. Flicker density is
    // Z^2 * sum_i KF_eff,i |Id_i|^AF_eff,i / (Cox L^2) / f with
    // Cox the global oxide capacitance and L = 1. The engine noise
    // function is never used to build the expectation; the
    // measured flicker part is (density - thermal-only density of
    // the same topology with cards stripped and global KF = 0).
    const BAND: f64 = 1.0e-6;
    let parameters = NoiseParameters {
        flicker_kf: 1.0e-6,
        flicker_af: 1.0,
        ..NoiseParameters::default()
    };
    let thermal_params = NoiseParameters {
        flicker_kf: 0.0,
        ..parameters
    };
    let circuit = parallel_drivers(Some(4.0e-6), None, None, None);
    let op = circuit.operating_point().unwrap();
    let vgs = op.voltage("in").unwrap() - op.voltage("0").unwrap_or(0.0);
    let vds = op.voltage("out").unwrap() - op.voltage("0").unwrap_or(0.0);
    let vov = vgs - 0.4;
    assert!(
        vov > 0.0 && vds > vov,
        "saturation gate: vov={vov} vds={vds}"
    );
    let beta = 1.0e-3 * 10.0 / 1.0;
    let id = 0.5 * beta * vov * vov;
    // Gate AC-grounded and lambda = 0 (gds = 0): Z = RD (see above).
    let transfer = 1.0e5;
    println!(
        "parallel analytic: vgs={vgs:e} vds={vds:e} vov={vov:e} Id={id:e} Z={transfer:e} (RD, gds=0)"
    );
    let run = |circuit: &Circuit, params: &NoiseParameters| {
        circuit
            .noise_with_parameters("out", "VIN", 100.0, 1.0e4, 5, params)
            .unwrap()
    };
    let thermal = run(&parallel_drivers(None, None, None, None), &thermal_params);
    let global_only = run(&parallel_drivers(None, None, None, None), &parameters);
    let kf4 = run(&circuit, &parameters);
    for (index, &frequency) in kf4.frequencies.iter().enumerate() {
        let flicker_global = global_only.output_density[index] - thermal.output_density[index];
        let flicker_kf4 = kf4.output_density[index] - thermal.output_density[index];
        let cox = parameters.oxide_capacitance;
        let expected_num = (4.0e-6 * id.abs().powf(1.0)
            + parameters.flicker_kf * id.abs().powf(1.0))
            / (cox * 1.0 * 1.0);
        let expected = transfer * transfer * expected_num / frequency;
        let ratio = flicker_kf4 / flicker_global;
        println!(
            "KF4x f={frequency:e}: measured flicker={flicker_kf4:e} expected={expected:e} \
             rel_dev={:e} ratio_vs_global={ratio:e} (weighted theory 2.5) thermal={:e}",
            relative(flicker_kf4, expected),
            thermal.output_density[index]
        );
        assert!(
            relative(flicker_kf4, expected) < BAND,
            "KF4x flicker part at {frequency} Hz: expected {expected:e}, got {flicker_kf4:e}"
        );
        assert!(
            relative(ratio, 2.5) < BAND,
            "weighted 4x/1x scaling at {frequency} Hz: ratio {ratio:e}"
        );
    }
    // AF variant: M1 card AF = 2 (KF falls back to the global),
    // M2 None. Numerator M1 becomes KF |Id|^2 / (Cox L^2).
    let af2_circuit = parallel_drivers(None, Some(2.0), None, None);
    let af2 = run(&af2_circuit, &parameters);
    for (index, &frequency) in af2.frequencies.iter().enumerate() {
        let flicker_af2 = af2.output_density[index] - thermal.output_density[index];
        let cox = parameters.oxide_capacitance;
        let expected_num = (parameters.flicker_kf * id.abs().powf(2.0)
            + parameters.flicker_kf * id.abs().powf(1.0))
            / (cox * 1.0 * 1.0);
        let expected = transfer * transfer * expected_num / frequency;
        println!(
            "AF2 f={frequency:e}: measured flicker={flicker_af2:e} expected={expected:e} \
             rel_dev={:e}",
            relative(flicker_af2, expected)
        );
        assert!(
            relative(flicker_af2, expected) < BAND,
            "AF=2 flicker part at {frequency} Hz: expected {expected:e}, got {flicker_af2:e}"
        );
    }
}

#[test]
fn flicker_card_resurrection_under_global_kf0_op() {
    // Gate 8 (OP half): global KF = 0 with a card KF > 0 re-enables
    // that device's flicker. The flicker part equals the analytic
    // card-KF value from the OP currents, the density exceeds the
    // thermal-only density, and it is bit-identical to the same
    // coefficient carried globally with a None card.
    const BAND: f64 = 1.0e-6;
    let card_kf = 1.0e-6;
    let global_off = NoiseParameters {
        flicker_kf: 0.0,
        flicker_af: 1.0,
        ..NoiseParameters::default()
    };
    let circuit = common_source_with_flicker(0.6, 100.0, 1.0e5, Some(card_kf), None);
    let op = circuit.operating_point().unwrap();
    let vgs = op.voltage("in").unwrap();
    let vds = op.voltage("out").unwrap();
    let vov = vgs - 0.4;
    assert!(
        vov > 0.0 && vds > vov,
        "saturation gate: vov={vov} vds={vds}"
    );
    let beta = 1.0e-3 * 10.0 / 1.0;
    let id = 0.5 * beta * vov * vov;
    // Gate AC-grounded and lambda = 0 (gds = 0): Z = RD.
    let transfer = 1.0e5;
    println!("resurrection analytic: vgs={vgs:e} vds={vds:e} Id={id:e} Z={transfer:e} (RD, gds=0)");
    let resurrected = circuit
        .noise_with_parameters("out", "VIN", 100.0, 1.0e4, 5, &global_off)
        .unwrap();
    let thermal = common_source_with_flicker(0.6, 100.0, 1.0e5, None, None)
        .noise_with_parameters("out", "VIN", 100.0, 1.0e4, 5, &global_off)
        .unwrap();
    let global_on = NoiseParameters {
        flicker_kf: card_kf,
        ..global_off
    };
    let global_carried = common_source_with_flicker(0.6, 100.0, 1.0e5, None, None)
        .noise_with_parameters("out", "VIN", 100.0, 1.0e4, 5, &global_on)
        .unwrap();
    println!(
        "resurrection bit-identical to global-carried KF: {}",
        resurrected.output_density == global_carried.output_density
    );
    assert_eq!(resurrected.output_density, global_carried.output_density);
    for (index, &frequency) in resurrected.frequencies.iter().enumerate() {
        let flicker = resurrected.output_density[index] - thermal.output_density[index];
        let cox = global_off.oxide_capacitance;
        let expected =
            transfer * transfer * (card_kf * id.abs().powf(1.0) / (cox * 1.0 * 1.0)) / frequency;
        println!(
            "resurrection f={frequency:e}: density={:e} thermal={:e} flicker={flicker:e} \
             expected={expected:e} rel_dev={:e}",
            resurrected.output_density[index],
            thermal.output_density[index],
            relative(flicker, expected)
        );
        assert!(resurrected.output_density[index] > thermal.output_density[index]);
        assert!(
            relative(flicker, expected) < BAND,
            "resurrected flicker at {frequency} Hz: expected {expected:e}, got {flicker:e}"
        );
    }
}

#[test]
fn flicker_card_guards_op_named_and_global_byte_identical() {
    // Gate 6 (OP half): effective AF < 0 with effective KF > 0 on a
    // card-carrying device is refused by name (device + effective
    // values); card KF = 0 admits a negative card AF (effective
    // KF = 0); a None-card (global-only) circuit keeps the legacy
    // global refusal byte-identically.
    let global_on = NoiseParameters {
        flicker_kf: 1.0e-6,
        flicker_af: 1.0,
        ..NoiseParameters::default()
    };
    // Card AF < 0, KF falls back to the positive global.
    let error = common_source_with_flicker(0.6, 100.0, 1.0e5, None, Some(-1.0))
        .noise_with_parameters("out", "VIN", 100.0, 1.0e3, 3, &global_on)
        .expect_err("card AF<0 with effective KF>0 must be refused by name");
    let message = error.to_string();
    println!("OP card-AF guard: {message}");
    assert!(
        message.contains("OP noise flicker AF is negative (-1) for device 'M1'"),
        "{message}"
    );
    assert!(message.contains("effective KF > 0 (0.000001)"), "{message}");
    // Card KF > 0 under a global KF = 0 with a negative global AF:
    // the effective pair is still refused, by device name.
    let global_off_negative_af = NoiseParameters {
        flicker_kf: 0.0,
        flicker_af: -1.0,
        ..NoiseParameters::default()
    };
    let error = common_source_with_flicker(0.6, 100.0, 1.0e5, Some(1.0e-6), None)
        .noise_with_parameters("out", "VIN", 100.0, 1.0e3, 3, &global_off_negative_af)
        .expect_err("card KF>0 with effective AF<0 must be refused by name");
    let message = error.to_string();
    println!("OP card-KF guard: {message}");
    assert!(
        message.contains("OP noise flicker AF is negative (-1) for device 'M1'"),
        "{message}"
    );
    assert!(message.contains("effective KF > 0 (0.000001)"), "{message}");
    // Card KF = Some(0.0) with card AF < 0: admitted, and exactly
    // the thermal-only density.
    let admitted = common_source_with_flicker(0.6, 100.0, 1.0e5, Some(0.0), Some(-1.0))
        .noise_with_parameters("out", "VIN", 100.0, 1.0e3, 3, &global_on)
        .unwrap();
    let global_off = NoiseParameters {
        flicker_kf: 0.0,
        ..global_on
    };
    let thermal = common_source_with_flicker(0.6, 100.0, 1.0e5, None, None)
        .noise_with_parameters("out", "VIN", 100.0, 1.0e3, 3, &global_off)
        .unwrap();
    println!(
        "OP card-KF0/AF<0 admitted bit-identical to thermal: {}",
        admitted.output_density == thermal.output_density
    );
    assert_eq!(admitted.output_density, thermal.output_density);
    // Global-only circuit: the legacy refusal string, byte-identical.
    let global_bad = NoiseParameters {
        flicker_kf: 1.0e-6,
        flicker_af: -1.0,
        ..NoiseParameters::default()
    };
    let error = common_source_with_flicker(0.6, 100.0, 1.0e5, None, None)
        .noise_with_parameters("out", "VIN", 100.0, 1.0e3, 3, &global_bad)
        .expect_err("global AF<0 with KF>0 must keep the legacy refusal");
    let message = error.to_string();
    println!("OP global guard: {message}");
    assert_eq!(
        message,
        "OP noise flicker AF is negative (-1) with KF > 0 (0.000001): the flicker \
         numerator KF*|Id|^AF is singular at Id = 0 at the operating point; \
         refusing AF < 0 with KF > 0 in OP noise (set KF = 0 for the \
         flicker-off legacy behaviour, or use AF >= 0)"
    );
}

#[test]
fn bsim4_flicker_card_legacy_pin_and_resurrection_op() {
    // The BSIM4 OP arm substitutes through the same resolver:
    // Some(global) is bit-identical to None, Some(0.0) pins to the
    // thermal-only density, and a card KF > 0 resurrects flicker
    // under a global KF = 0 (bit-identical to carrying it globally).
    let bsim_circuit = |flicker_kf: Option<f64>, flicker_af: Option<f64>| {
        let mut card = match DeviceModelPackage::open_demo_bsim4().device("nmos") {
            Some(DeviceModel::Bsim4(card)) => *card,
            other => panic!("open_demo_bsim4 must declare an nmos card: {other:?}"),
        };
        card.width = 1.0e-3;
        card.u0 = 0.8;
        card.flicker_kf = flicker_kf;
        card.flicker_af = flicker_af;
        let mut circuit = Circuit::new();
        let vdd = circuit.node("vdd");
        let gate = circuit.node("gate");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_source("VDD", vdd, ground, 1.8);
        circuit.voltage_source("VG", gate, ground, 0.9);
        circuit.resistor("RD", vdd, output, 2_000.0);
        circuit.bsim4_mosfet("M1", output, gate, ground, ground, card);
        circuit
    };
    let parameters = NoiseParameters {
        flicker_kf: 1.0e-25,
        flicker_af: 1.0,
        ..NoiseParameters::default()
    };
    let reference = bsim_circuit(None, None)
        .noise_with_parameters("out", "VG", 100.0, 1.0e4, 5, &parameters)
        .unwrap();
    let card = bsim_circuit(Some(parameters.flicker_kf), Some(parameters.flicker_af))
        .noise_with_parameters("out", "VG", 100.0, 1.0e4, 5, &parameters)
        .unwrap();
    println!(
        "BSIM4 OP legacy bit-identical: {} (density[0]={:e})",
        reference.output_density == card.output_density,
        reference.output_density[0]
    );
    assert_eq!(card.output_density, reference.output_density);
    let pinned = bsim_circuit(Some(0.0), None)
        .noise_with_parameters("out", "VG", 100.0, 1.0e4, 5, &parameters)
        .unwrap();
    let thermal_params = NoiseParameters {
        flicker_kf: 0.0,
        ..parameters
    };
    let thermal = bsim_circuit(None, None)
        .noise_with_parameters("out", "VG", 100.0, 1.0e4, 5, &thermal_params)
        .unwrap();
    println!(
        "BSIM4 OP KF0 pin bit-identical: {}",
        pinned.output_density == thermal.output_density
    );
    assert_eq!(pinned.output_density, thermal.output_density);
    let resurrected = bsim_circuit(Some(1.0e-25), None)
        .noise_with_parameters("out", "VG", 100.0, 1.0e4, 5, &thermal_params)
        .unwrap();
    println!(
        "BSIM4 OP resurrection: density={:e} thermal={:e} bit-identical-to-global={}",
        resurrected.output_density[0],
        thermal.output_density[0],
        resurrected.output_density == reference.output_density
    );
    assert!(resurrected.output_density[0] > thermal.output_density[0]);
    assert_eq!(resurrected.output_density, reference.output_density);
}
