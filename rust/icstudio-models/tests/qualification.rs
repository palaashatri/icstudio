//! Qualification of [`Bsim4Subset`] against analytic references.
//!
//! Each test measures one documented property of the equation family and
//! compares it with a closed-form expectation:
//!
//! 1. the long-channel square-law limit,
//! 2. the subthreshold swing `NFACTOR * Vt * ln(10)`,
//! 3. DIBL `dVth/dVds = -ETA0` by iso-current threshold extraction,
//! 4. the body effect `dVth/dVbs` at the documented `K1` rate,
//! 5. continuity across the weak/strong inversion and linear/saturation
//!    boundaries,
//! 6. the terminal derivatives against an independent finite difference,
//! 7. monotonicity of `Id` over a `Vgs` sweep,
//! 8. the temperature trends: `Vth` linear in `T` at `KT1` and mobility
//!    following the `UTE` power law (both falling as the device heats),
//! 9. `W/L` scaling in the square-law limit,
//! 10. the `RDS` series-resistance reduction against an independent
//!     fixed-point solution of the documented implicit relation, and
//! 11. the saturation output resistance `ro = 1/gds` against the
//!     channel-length-modulation expectation.
//!
//! The last test prints a qualification table (run with `-- --nocapture` to
//! see it on a passing run).
//!
//! # KP mapping
//!
//! The Level-1 transconductance parameter is the low-field conductance per
//! square of the subset card: `KP = U0_SI * Cox` with
//! `U0_SI = U0 * 1e-4` (cm^2/(V s) to m^2/(V s)) and
//! `Cox = eps_ox / TOXE` (F/m^2). The subset's strong-inversion current is
//! `0.5 * U0_SI * Cox * (W/L) * Vgsteff^2`, which is the Level-1 saturation
//! current with that `KP` once `Vgsteff -> Vgs - Vth`.

use icstudio_models::{Bsim4Subset, NOMINAL_TEMPERATURE_K};

/// Relative error at which a quantity counts as matching its reference.
const SQUARE_LAW_TOLERANCE: f64 = 0.02;
const SUBTHRESHOLD_TOLERANCE: f64 = 0.01;
const DIBL_TOLERANCE: f64 = 0.01;
const BODY_EFFECT_TOLERANCE: f64 = 0.01;
const CONTINUITY_TOLERANCE: f64 = 1.0e-6;
const DERIVATIVE_TOLERANCE: f64 = 1.0e-4;
const MONOTONICITY_TOLERANCE: f64 = 1.0e-12;
const VDS_CONTINUITY_TOLERANCE: f64 = 1.0e-6;
const TEMPERATURE_TOLERANCE: f64 = 1.0e-12;
const MOBILITY_TOLERANCE: f64 = 1.0e-12;
const UA_TOLERANCE: f64 = 1.0e-12;
const SCALING_TOLERANCE: f64 = 1.0e-12;
const RDS_TOLERANCE: f64 = 1.0e-6;
const OUTPUT_RESISTANCE_TOLERANCE: f64 = 1.0e-3;
/// A temperature well above nominal for the trend checks.
const HOT_TEMPERATURE_K: f64 = 350.0;

/// The Level-1 transconductance parameter implied by a subset card:
/// `KP = U0_SI * Cox` (A/V^2), documented in the module header.
fn level1_kp(card: &Bsim4Subset) -> f64 {
    card.u0 * 1.0e-4 * card.oxide_capacitance()
}

/// A card in the long-channel square-law limit.
///
/// * `ETA0 = 0` and `K1 = 0` remove DIBL and body effect, so `Vth = VTH0`.
/// * `VSAT = 1e9 m/s` makes `Esat L` (5e4 V here) far above every overdrive,
///   so the velocity-saturation denominator is 1 to within 2e-5.
/// * `NFACTOR = 1` sharpens the weak/strong knee: `2 n Vt = 51.7 mV`, so at
///   the smallest overdrive used below (0.3 V, about 5.8 times `2 n Vt`) the
///   softplus excess `exp(-x)` is ~0.3% in `Vgsteff` and ~0.6% in `Id`,
///   inside the 2% budget.
fn square_law_card() -> Bsim4Subset {
    Bsim4Subset {
        eta0: 0.0,
        k1: 0.0,
        vsat: 1.0e9,
        nfactor: 1.0,
        lambda: 0.05,
        ..Bsim4Subset::default()
    }
}

/// Level-1 drain current with the KP mapping above (piecewise linear/saturation).
fn level1_current(card: &Bsim4Subset, vgs: f64, vds: f64) -> f64 {
    let beta = level1_kp(card) * card.width / card.length;
    let overdrive = vgs - card.vth0;
    let clm = 1.0 + card.lambda * vds;
    if vds < overdrive {
        beta * (overdrive * vds - 0.5 * vds * vds) * clm
    } else {
        0.5 * beta * overdrive * overdrive * clm
    }
}

/// Maximum relative deviation from the Level-1 formula over a vgs/vds grid,
/// in saturation and in the linear region.
fn square_law_max_error() -> f64 {
    let card = square_law_card();
    let mut worst: f64 = 0.0;
    for &vgs in &[0.8, 1.0, 1.2, 1.4] {
        for &vds in &[0.2, 0.4, 0.6, 1.0, 1.6, 2.0] {
            let overdrive = vgs - card.vth0;
            // Stay 0.1 V away from the linear/saturation kink.
            if (vds - overdrive).abs() < 0.1 {
                continue;
            }
            let expected = level1_current(&card, vgs, vds);
            assert!(expected > 0.0);
            let actual = card.drain_current(vgs, vds, 0.0);
            worst = worst.max((actual - expected).abs() / expected);
        }
    }
    worst
}

#[test]
fn long_channel_square_law_limit() {
    let error = square_law_max_error();
    assert!(
        error <= SQUARE_LAW_TOLERANCE,
        "max relative Id error {error} exceeds {SQUARE_LAW_TOLERANCE}"
    );
}

/// Swing measured between two deep-weak-inversion points one overdrive
/// interval apart, in V/decade.
fn measured_subthreshold_swing() -> f64 {
    let card = Bsim4Subset::default();
    let vth = card.threshold_voltage(1.0, 0.0);
    let low = card.drain_current(vth - 0.5, 1.0, 0.0);
    let high = card.drain_current(vth - 0.35, 1.0, 0.0);
    assert!(low > 0.0 && high > low);
    0.15 / (high / low).log10()
}

#[test]
fn subthreshold_swing_matches_nfactor_vt_ln10() {
    let card = Bsim4Subset::default();
    let measured = measured_subthreshold_swing();
    let expected = card.subthreshold_swing();
    let error = (measured - expected).abs() / expected;
    assert!(
        error <= SUBTHRESHOLD_TOLERANCE,
        "swing {measured} V/dec vs expected {expected} V/dec ({error} relative)"
    );
}

/// The gate voltage at which the drain current equals `target`, by bisection.
fn iso_current_vgs(card: &Bsim4Subset, vds: f64, target: f64) -> f64 {
    let vth = card.threshold_voltage(vds, 0.0);
    let (mut low, mut high) = (vth - 1.0, vth + 0.5);
    for _ in 0..200 {
        let middle = 0.5 * (low + high);
        if card.drain_current(middle, vds, 0.0) < target {
            low = middle;
        } else {
            high = middle;
        }
    }
    0.5 * (low + high)
}

/// `dVth/dVds` extracted from the shift of the iso-current gate voltage.
///
/// `LAMBDA = 0` removes the output-conductance factor, so at a fixed current
/// the gate voltage shift is exactly the threshold shift.
fn measured_dibl_slope() -> f64 {
    let card = Bsim4Subset {
        lambda: 0.0,
        ..Bsim4Subset::default()
    };
    let reference_vds = 0.1;
    let target = card.drain_current(
        card.threshold_voltage(reference_vds, 0.0) - 0.3,
        reference_vds,
        0.0,
    );
    let low = iso_current_vgs(&card, reference_vds, target);
    let high = iso_current_vgs(&card, 1.2, target);
    (high - low) / (1.2 - reference_vds)
}

#[test]
fn dibl_matches_minus_eta0() {
    let card = Bsim4Subset::default();
    let measured = measured_dibl_slope();
    let error = (measured + card.eta0).abs() / card.eta0;
    assert!(
        error <= DIBL_TOLERANCE,
        "dVth/dVds {measured} vs -ETA0 {} ({error} relative)",
        -card.eta0
    );
}

/// Threshold shift at `vbs = -0.5 V`, measured by iso-current extraction.
fn measured_body_effect() -> f64 {
    let card = Bsim4Subset {
        lambda: 0.0,
        ..Bsim4Subset::default()
    };
    let vds = 0.8;
    let target = card.drain_current(card.threshold_voltage(vds, 0.0) - 0.3, vds, 0.0);
    let zero = iso_current_vgs(&card, vds, target);
    // The same gate search with the body bias applied: Id is a function of
    // (Vgs - Vth), so the shift in the extracted gate voltage is the shift in
    // threshold.
    let biased = iso_current_vgs_at_vbs(&card, vds, -0.5, target);
    biased - zero
}

fn iso_current_vgs_at_vbs(card: &Bsim4Subset, vds: f64, vbs: f64, target: f64) -> f64 {
    let vth = card.threshold_voltage(vds, vbs);
    let (mut low, mut high) = (vth - 1.0, vth + 0.5);
    for _ in 0..200 {
        let middle = 0.5 * (low + high);
        if card.drain_current(middle, vds, vbs) < target {
            low = middle;
        } else {
            high = middle;
        }
    }
    0.5 * (low + high)
}

#[test]
fn body_effect_follows_the_k1_rate() {
    let card = Bsim4Subset::default();
    let measured = measured_body_effect();
    let expected = card.k1 * ((card.phi + 0.5).sqrt() - card.phi.sqrt());
    let error = (measured - expected).abs() / expected;
    assert!(
        error <= BODY_EFFECT_TOLERANCE,
        "dVth(-0.5 V) {measured} vs K1 rate {expected} ({error} relative)"
    );
    // Reverse body bias raises the threshold; forward bias lowers it.
    assert!(card.threshold_voltage(0.0, -1.0) > card.threshold_voltage(0.0, 0.0));
    assert!(card.threshold_voltage(0.0, 0.3) < card.threshold_voltage(0.0, 0.0));
}

/// Maximum relative jump between consecutive currents on a fine vgs sweep
/// across the weak/strong transition.
fn max_continuity_jump() -> f64 {
    let card = Bsim4Subset::default();
    let vds = 0.8;
    let vbs = -0.1;
    let vth = card.threshold_voltage(vds, vbs);
    let step = 1.0e-8;
    let points = 1_000_000; // +/- 5 mV around the knee
    let mut previous = card.drain_current(vth - 0.5 * points as f64 * step, vds, vbs);
    let mut worst: f64 = 0.0;
    for index in 1..=points {
        let vgs = vth - 0.5 * points as f64 * step + index as f64 * step;
        let current = card.drain_current(vgs, vds, vbs);
        let jump = (current - previous).abs() / current.abs().max(previous.abs());
        worst = worst.max(jump);
        previous = current;
    }
    worst
}

#[test]
fn current_is_continuous_across_the_weak_strong_transition() {
    let jump = max_continuity_jump();
    assert!(
        jump < CONTINUITY_TOLERANCE,
        "relative jump {jump} exceeds {CONTINUITY_TOLERANCE}"
    );
}

/// Bias points covering linear, near-threshold, saturation, and reverse mode.
const DERIVATIVE_BIASES: [(f64, f64, f64); 5] = [
    (0.7, 0.2, 0.0),
    (0.9, 0.05, 0.0),
    (1.0, 0.8, -0.2),
    (1.4, 1.2, -0.5),
    (0.55, 0.5, -0.1),
];

/// Maximum relative difference between the card derivatives and central
/// finite differences with an independent step `h = 1e-4 V`.
fn derivative_max_error() -> f64 {
    let card = Bsim4Subset::default();
    let h = 1.0e-4;
    let mut worst: f64 = 0.0;
    for &(vgs, vds, vbs) in &DERIVATIVE_BIASES {
        let currents = card.terminal_currents(vgs, vds, vbs);
        let gm = (card.drain_current(vgs + h, vds, vbs) - card.drain_current(vgs - h, vds, vbs))
            / (2.0 * h);
        let gds = (card.drain_current(vgs, vds + h, vbs) - card.drain_current(vgs, vds - h, vbs))
            / (2.0 * h);
        let gmb = (card.drain_current(vgs, vds, vbs + h) - card.drain_current(vgs, vds, vbs - h))
            / (2.0 * h);
        for (label, actual, expected) in [
            ("gm", currents.gm, gm),
            ("gds", currents.gds, gds),
            ("gmb", currents.gmb, gmb),
        ] {
            let scale = expected.abs().max(1e-12);
            let error = (actual - expected).abs() / scale;
            assert!(
                error <= DERIVATIVE_TOLERANCE,
                "{label} at ({vgs}, {vds}, {vbs}): {actual} vs {expected} ({error} relative)"
            );
            worst = worst.max(error);
        }
    }
    worst
}

#[test]
fn derivatives_match_central_finite_differences() {
    let error = derivative_max_error();
    assert!(
        error <= DERIVATIVE_TOLERANCE,
        "max derivative error {error} exceeds {DERIVATIVE_TOLERANCE}"
    );
}

/// Largest relative *decrease* of `Id` between consecutive points of a `Vgs`
/// sweep from below threshold into strong inversion. `Id` is monotone in
/// `Vgs`, so the expected value is exactly zero.
fn max_monotonicity_drop() -> f64 {
    let card = Bsim4Subset::default();
    let vds = 1.0;
    let steps = 4_000;
    let mut previous = card.drain_current(-0.5, vds, 0.0);
    let mut worst: f64 = 0.0;
    for index in 1..=steps {
        let vgs = -0.5 + index as f64 * 2.0 / steps as f64;
        let current = card.drain_current(vgs, vds, 0.0);
        let drop = (previous - current).max(0.0) / previous.abs().max(current.abs()).max(1.0e-300);
        worst = worst.max(drop);
        previous = current;
    }
    worst
}

#[test]
fn drain_current_is_monotonic_in_vgs() {
    let drop = max_monotonicity_drop();
    assert!(
        drop <= MONOTONICITY_TOLERANCE,
        "largest relative Id drop {drop} exceeds {MONOTONICITY_TOLERANCE}"
    );
}

/// The saturation voltage of the documented equations, re-derived
/// independently from the module documentation with `ETA0 = 0` (so the
/// threshold does not itself depend on `Vds`):
/// `Vgsteff = 2 n Vt ln(1 + exp((Vgs - Vth) / (2 n Vt)))`,
/// `Esat L = 2 VSAT L / mu`, and `Vdsat = Vgsteff Esat L / (Vgsteff + Esat L)`.
fn documented_vdsat(card: &Bsim4Subset, vgs: f64, vbs: f64) -> f64 {
    let vt = card.thermal_voltage();
    let n = card.nfactor;
    let two_n_vt = 2.0 * n * vt;
    let vth = card.threshold_voltage(0.0, vbs);
    let vgsteff = two_n_vt * ((vgs - vth) / two_n_vt).exp().ln_1p();
    let mobility = card.u0 * 1.0e-4; // at TNOM with UA = 0
    let esat_length = 2.0 * card.vsat / mobility * card.length;
    vgsteff * esat_length / (vgsteff + esat_length)
}

/// Relative jump of `Id` across the linear/saturation boundary at the
/// documented `Vdsat` (the shaping interpolation is C1 there).
fn vds_boundary_jump() -> f64 {
    let card = Bsim4Subset {
        eta0: 0.0,
        ..Bsim4Subset::default()
    };
    let vgs = 1.2;
    let boundary = documented_vdsat(&card, vgs, 0.0);
    let delta = 1.0e-9;
    let below = card.drain_current(vgs, boundary - delta, 0.0);
    let above = card.drain_current(vgs, boundary + delta, 0.0);
    (above - below).abs() / above.abs().max(below.abs())
}

#[test]
fn current_is_continuous_across_the_linear_saturation_boundary() {
    let jump = vds_boundary_jump();
    assert!(
        jump <= VDS_CONTINUITY_TOLERANCE,
        "relative jump {jump} across Vdsat exceeds {VDS_CONTINUITY_TOLERANCE}"
    );
}

/// Error of the linear threshold-temperature shift against `KT1 (T - TNOM)`.
fn threshold_temperature_error() -> f64 {
    let cold = Bsim4Subset::default();
    let hot = Bsim4Subset {
        temperature_k: HOT_TEMPERATURE_K,
        ..Bsim4Subset::default()
    };
    let measured = hot.threshold_voltage(0.0, 0.0) - cold.threshold_voltage(0.0, 0.0);
    let expected = cold.kt1 * (HOT_TEMPERATURE_K - NOMINAL_TEMPERATURE_K);
    assert!(
        hot.threshold_voltage(0.0, 0.0) < cold.threshold_voltage(0.0, 0.0),
        "Vth must fall as the device heats"
    );
    (measured - expected).abs() / expected.abs()
}

/// Error of the mobility temperature ratio against `(T/TNOM)^UTE`.
fn mobility_temperature_error() -> f64 {
    let cold = Bsim4Subset::default();
    let hot = Bsim4Subset {
        temperature_k: HOT_TEMPERATURE_K,
        ..Bsim4Subset::default()
    };
    let vgsteff = 0.5;
    let measured = hot.effective_mobility(vgsteff) / cold.effective_mobility(vgsteff);
    let expected = (HOT_TEMPERATURE_K / NOMINAL_TEMPERATURE_K).powf(cold.ute);
    assert!(
        hot.effective_mobility(vgsteff) < cold.effective_mobility(vgsteff),
        "mobility must fall as the device heats"
    );
    (measured - expected).abs() / expected
}

#[test]
fn temperature_lowers_threshold_and_mobility() {
    assert!(threshold_temperature_error() <= TEMPERATURE_TOLERANCE);
    assert!(mobility_temperature_error() <= MOBILITY_TOLERANCE);
}

/// Error of the `UA` mobility factor `1 / (1 + UA Vgsteff / TOXE)`.
fn mobility_degradation_error() -> f64 {
    let degraded = Bsim4Subset {
        ua: 1.0e-9,
        ..Bsim4Subset::default()
    };
    let ideal = Bsim4Subset::default();
    let vgsteff = 0.8;
    let measured = degraded.effective_mobility(vgsteff) / ideal.effective_mobility(vgsteff);
    let expected = 1.0 / (1.0 + degraded.ua * vgsteff / degraded.toxe);
    assert!(
        degraded.effective_mobility(vgsteff) < ideal.effective_mobility(vgsteff),
        "UA must reduce the effective mobility"
    );
    assert!(
        degraded.drain_current(1.4, 1.0, 0.0) < ideal.drain_current(1.4, 1.0, 0.0),
        "UA must reduce the drain current"
    );
    (measured - expected).abs() / expected
}

#[test]
fn mobility_degradation_follows_the_ua_parameter() {
    let error = mobility_degradation_error();
    assert!(
        error <= UA_TOLERANCE,
        "UA mobility factor error {error} exceeds {UA_TOLERANCE}"
    );
}

/// Worst relative error of the exact `W` and `L` scaling in the square-law
/// limit (`VSAT = 0`, `RDS = 0`): doubling `W` or halving `L` doubles `Id`.
fn scaling_max_error() -> f64 {
    let base = Bsim4Subset {
        vsat: 0.0,
        ..Bsim4Subset::default()
    };
    let bias = (0.8, 0.4, -0.2);
    let reference = base.drain_current(bias.0, bias.1, bias.2);
    let wide = Bsim4Subset {
        width: 2.0 * base.width,
        ..base
    };
    let short = Bsim4Subset {
        length: 0.5 * base.length,
        ..base
    };
    let width_error = (wide.drain_current(bias.0, bias.1, bias.2) / reference - 2.0).abs() / 2.0;
    let length_error = (short.drain_current(bias.0, bias.1, bias.2) / reference - 2.0).abs() / 2.0;
    width_error.max(length_error)
}

#[test]
fn current_scales_exactly_with_width_over_length() {
    let error = scaling_max_error();
    assert!(
        error <= SCALING_TOLERANCE,
        "max W/L scaling error {error} exceeds {SCALING_TOLERANCE}"
    );
}

/// Error of the `RDS`-reduced current against an independent fixed-point
/// solution of the documented implicit relation.
fn rds_current_error() -> f64 {
    let card = Bsim4Subset {
        rds: 100.0,
        ..Bsim4Subset::default()
    };
    let (vgs, vds, vbs) = (1.2, 1.0, 0.0);
    let intrinsic = Bsim4Subset { rds: 0.0, ..card };
    let measured = card.drain_current(vgs, vds, vbs);
    let mut expected = intrinsic.drain_current(vgs, vds, vbs);
    for _ in 0..200 {
        expected = intrinsic.drain_current(
            vgs - 0.5 * expected * card.rds,
            vds - expected * card.rds,
            vbs - 0.5 * expected * card.rds,
        );
    }
    assert!(
        measured < intrinsic.drain_current(vgs, vds, vbs),
        "RDS must reduce the drain current"
    );
    let more = Bsim4Subset { rds: 200.0, ..card };
    assert!(
        more.drain_current(vgs, vds, vbs) < measured,
        "Id must fall further as RDS grows"
    );
    (measured - expected).abs() / expected
}

#[test]
fn series_resistance_reduces_the_drain_current() {
    let error = rds_current_error();
    assert!(
        error <= RDS_TOLERANCE,
        "RDS current error {error} exceeds {RDS_TOLERANCE}"
    );
}

/// Relative error of `ro = 1/gds` against `(1 + LAMBDA Vds) / (LAMBDA Id)`.
///
/// `ETA0 = 0` isolates channel-length modulation from DIBL and `RDS = 0`
/// keeps the output conductance intrinsic.
fn output_resistance_error() -> f64 {
    let card = Bsim4Subset {
        eta0: 0.0,
        ..Bsim4Subset::default()
    };
    let (vgs, vds, vbs) = (1.2, 1.5, 0.0);
    let currents = card.terminal_currents(vgs, vds, vbs);
    let expected = (1.0 + card.lambda * vds) / (card.lambda * currents.id);
    let measured = 1.0 / currents.gds;
    (measured - expected).abs() / expected
}

#[test]
fn output_resistance_matches_channel_length_modulation() {
    let error = output_resistance_error();
    assert!(
        error <= OUTPUT_RESISTANCE_TOLERANCE,
        "ro error {error} exceeds {OUTPUT_RESISTANCE_TOLERANCE}"
    );
}

struct Measurement {
    name: &'static str,
    measured: f64,
    expected: f64,
    tolerance: f64,
    unit: &'static str,
}

fn measurements() -> Vec<Measurement> {
    let card = Bsim4Subset::default();
    vec![
        Measurement {
            name: "square-law Id error",
            measured: square_law_max_error(),
            expected: 0.0,
            tolerance: SQUARE_LAW_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "subthreshold swing",
            measured: measured_subthreshold_swing(),
            expected: card.subthreshold_swing(),
            tolerance: SUBTHRESHOLD_TOLERANCE * card.subthreshold_swing(),
            unit: "V/dec",
        },
        Measurement {
            name: "DIBL dVth/dVds",
            measured: measured_dibl_slope(),
            expected: -card.eta0,
            tolerance: DIBL_TOLERANCE * card.eta0,
            unit: "V/V",
        },
        Measurement {
            name: "body effect dVth(-0.5)",
            measured: measured_body_effect(),
            expected: card.k1 * ((card.phi + 0.5).sqrt() - card.phi.sqrt()),
            tolerance: BODY_EFFECT_TOLERANCE
                * card.k1
                * ((card.phi + 0.5).sqrt() - card.phi.sqrt()),
            unit: "V",
        },
        Measurement {
            name: "continuity max jump",
            measured: max_continuity_jump(),
            expected: 0.0,
            tolerance: CONTINUITY_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "derivative max error",
            measured: derivative_max_error(),
            expected: 0.0,
            tolerance: DERIVATIVE_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "monotonicity max drop",
            measured: max_monotonicity_drop(),
            expected: 0.0,
            tolerance: MONOTONICITY_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "Vdsat continuity jump",
            measured: vds_boundary_jump(),
            expected: 0.0,
            tolerance: VDS_CONTINUITY_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "Vth temperature error",
            measured: threshold_temperature_error(),
            expected: 0.0,
            tolerance: TEMPERATURE_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "mobility temp error",
            measured: mobility_temperature_error(),
            expected: 0.0,
            tolerance: MOBILITY_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "UA mobility factor error",
            measured: mobility_degradation_error(),
            expected: 0.0,
            tolerance: UA_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "W/L scaling max error",
            measured: scaling_max_error(),
            expected: 0.0,
            tolerance: SCALING_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "RDS current error",
            measured: rds_current_error(),
            expected: 0.0,
            tolerance: RDS_TOLERANCE,
            unit: "relative",
        },
        Measurement {
            name: "ro vs LAMBDA error",
            measured: output_resistance_error(),
            expected: 0.0,
            tolerance: OUTPUT_RESISTANCE_TOLERANCE,
            unit: "relative",
        },
    ]
}

#[test]
fn qualification_table() {
    // KP mapping used by the square-law reference.
    let square_law = square_law_card();
    println!(
        "Bsim4Subset qualification (T = {NOMINAL_TEMPERATURE_K} K, \
         KP = U0*1e-4*eps_ox/TOXE = {:.6e} A/V^2)",
        level1_kp(&square_law)
    );
    println!(
        "{:<24} {:>14} {:>14} {:>12} {:>8}  verdict",
        "test", "measured", "expected", "tolerance", "unit"
    );
    for row in measurements() {
        let error = (row.measured - row.expected).abs();
        let pass = error <= row.tolerance;
        println!(
            "{:<24} {:>14.6e} {:>14.6e} {:>12.2e} {:>8}  {}",
            row.name,
            row.measured,
            row.expected,
            row.tolerance,
            row.unit,
            if pass { "PASS" } else { "FAIL" }
        );
        assert!(
            pass,
            "{}: measured {}, expected {} +/- {}",
            row.name, row.measured, row.expected, row.tolerance
        );
    }
}
