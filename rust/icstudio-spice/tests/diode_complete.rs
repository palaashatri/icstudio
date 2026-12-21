//! Diode completeness gates: series resistance, junction/diffusion
//! charge, reverse breakdown, parser arms and run-identity folding,
//! against this crate's public API only.
//!
//! Every expectation is derived in-test from the `DiodeModel` fields
//! (the documented capped Shockley law, the implicit RS relation
//! `Vj = Vd - Id * RS` solved here by an independent bisection, the
//! junction-charge integral, and the capped breakdown branch); the
//! engine evaluator is never called to build an expectation. The
//! bit-identical legacy gate for the all-defaults card lives in
//! `src/lib.rs` (`legacy_diode_defaults_are_bit_identical`, constants
//! recorded from the pre-completeness evaluator) and in the models
//! crate's default-card test; this file gates the end-to-end paths
//! (OP/AC/tran/HB/PAC/noise) that consume the evaluator.

use std::collections::BTreeMap;

use icstudio_netlist::SpiceParser;
use icstudio_spice::{
    AccuracyMode, Circuit, Complex, DiodeModel, Element, HbOptions, PacOptions, Waveform,
    from_netlist, parse_diode_model_card,
};

const TEMPERATURE: f64 = 300.15;
const BOLTZMANN: f64 = 1.380_649e-23;
const ELECTRON_CHARGE: f64 = 1.602_176_634e-19;

fn relative(actual: f64, expected: f64) -> f64 {
    (actual - expected).abs() / expected.abs().max(1e-30)
}

// ---------------------------------------------------------------------
// In-test analytic diode model (documented semantics, independent
// implicit solves). Fixtures keep `xti = 0`, so `Is` is the field
// value at the (nominal) circuit temperature.
// ---------------------------------------------------------------------

fn vt_of(model: &DiodeModel) -> f64 {
    model.emission * model.thermal_voltage
}

fn vcrit_of(model: &DiodeModel) -> f64 {
    let vt = vt_of(model);
    vt * (vt / (2.0_f64.sqrt() * model.saturation_current)).ln()
}

fn shock_exp(vj: f64, model: &DiodeModel) -> f64 {
    let vt = vt_of(model);
    let vcrit = vcrit_of(model);
    (vj.min(vcrit) / vt).clamp(-100.0, vcrit / vt).exp()
}

fn shock_uncapped(vj: f64, model: &DiodeModel) -> bool {
    let vt = vt_of(model);
    let raw = vj / vt;
    raw <= vcrit_of(model) / vt && raw >= -100.0
}

fn shock_current(vj: f64, model: &DiodeModel) -> f64 {
    model.saturation_current * (shock_exp(vj, model) - 1.0)
}

fn shock_gd_stamp(vj: f64, model: &DiodeModel) -> f64 {
    model.saturation_current / vt_of(model) * shock_exp(vj, model)
}

fn breakdown_active(model: &DiodeModel) -> bool {
    model.bv > 0.0 && model.ibv > 0.0
}

fn junction_current(vj: f64, model: &DiodeModel) -> f64 {
    let mut current = shock_current(vj, model);
    if breakdown_active(model) && vj < -model.bv {
        let y = (-(vj + model.bv) / vt_of(model)).min(vcrit_of(model) / vt_of(model));
        current += -model.ibv * y.exp();
    }
    current
}

fn junction_gd_stamp(vj: f64, model: &DiodeModel) -> f64 {
    let mut gd = shock_gd_stamp(vj, model);
    if breakdown_active(model) && vj < -model.bv {
        let y = (-(vj + model.bv) / vt_of(model)).min(vcrit_of(model) / vt_of(model));
        gd += model.ibv / vt_of(model) * y.exp();
    }
    gd
}

fn junction_gd_true(vj: f64, model: &DiodeModel) -> f64 {
    let mut gd = if shock_uncapped(vj, model) {
        shock_gd_stamp(vj, model)
    } else {
        0.0
    };
    if breakdown_active(model) && vj < -model.bv {
        let y_raw = -(vj + model.bv) / vt_of(model);
        if y_raw < vcrit_of(model) / vt_of(model) {
            gd += model.ibv / vt_of(model) * y_raw.exp();
        }
    }
    gd
}

/// Independent bisection for `Vj + RS * Id_junction(Vj) = Vd`
/// (monotone residual; bracket from the capped current bounds).
fn solve_vj(vd: f64, model: &DiodeModel) -> f64 {
    if model.rs == 0.0 {
        return vd;
    }
    let vcrit = vcrit_of(model);
    let id_max = model.saturation_current * ((vcrit / vt_of(model)).exp() - 1.0);
    let mut id_min = model.saturation_current * ((-100.0_f64).exp() - 1.0);
    if breakdown_active(model) {
        id_min += -model.ibv * (vcrit / vt_of(model)).exp();
    }
    let residual = |vj: f64| vj + model.rs * junction_current(vj, model) - vd;
    let mut lo = vd - model.rs * id_max - 1.0;
    let mut hi = vd - model.rs * id_min + 1.0;
    assert!(
        residual(lo) < 0.0 && residual(hi) > 0.0,
        "bracket [{lo}, {hi}]"
    );
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if residual(mid) > 0.0 {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    0.5 * (lo + hi)
}

fn terminal_current(vd: f64, model: &DiodeModel) -> f64 {
    junction_current(solve_vj(vd, model), model)
}

fn terminal_gd_stamp(vd: f64, model: &DiodeModel) -> f64 {
    let gd_j = junction_gd_stamp(solve_vj(vd, model), model);
    if model.rs == 0.0 {
        gd_j
    } else {
        gd_j / (1.0 + model.rs * gd_j)
    }
}

/// Analytic terminal charge `Q(Vd)` (anode) and terminal capacitance
/// `dQ/dVd`, derived in-test from the documented formulas:
/// diffusion `TT * Is * (exp_capped - 1) / vt` (derivative zero where
/// the cap/floor is active) plus junction
/// `CJO * PB / (1 - M) * (1 - (1 - Vj/PB)^(1 - M))` clamped like the
/// Level-1 junction charge (argument floor 0.05, linear beyond),
/// differentiated through `dVj/dVd = 1 / (1 + RS * gd_j_true)`.
fn terminal_charge_and_capacitance(vd: f64, model: &DiodeModel) -> (f64, f64) {
    let vj = solve_vj(vd, model);
    let vt = vt_of(model);
    let mut charge = 0.0;
    let mut cap_int = 0.0;
    if model.tt > 0.0 {
        charge += model.tt * model.saturation_current * (shock_exp(vj, model) - 1.0) / vt;
        if shock_uncapped(vj, model) {
            // Exact derivative of the diffusion charge wrt Vj.
            cap_int += model.tt * model.saturation_current / (vt * vt) * shock_exp(vj, model);
        }
    }
    if model.cjo > 0.0 {
        let pb = model.pb;
        let floor = 0.05;
        let clamp_v = pb * (1.0 - floor);
        let charge_of = |arg: f64| {
            if model.m == 1.0 {
                -model.cjo * pb * arg.ln()
            } else {
                model.cjo * pb / (1.0 - model.m) * (1.0 - arg.powf(1.0 - model.m))
            }
        };
        if vj <= clamp_v {
            let arg = 1.0 - vj / pb;
            charge += charge_of(arg);
            cap_int += model.cjo * arg.powf(-model.m);
        } else {
            let cap_clamped = model.cjo * floor.powf(-model.m);
            charge += charge_of(floor) + cap_clamped * (vj - clamp_v);
            cap_int += cap_clamped;
        }
    }
    let capacitance = if model.rs == 0.0 {
        cap_int
    } else {
        cap_int / (1.0 + model.rs * junction_gd_true(vj, model))
    };
    (charge, capacitance)
}

/// Bare current-source -> diode fixture (diode_limiting shape).
fn bare_diode(model: DiodeModel, forced_current: f64) -> (Circuit, usize) {
    let mut circuit = Circuit::new();
    let out = circuit.node("out");
    let ground = circuit.ground();
    circuit.current_source("I1", out, ground, forced_current);
    circuit.diode("D1", out, ground, model);
    (circuit, out)
}

/// Source -> R -> diode-to-ground fixture with a unit AC probe.
fn biased_diode(model: DiodeModel, resistance: f64, bias: f64) -> (Circuit, usize) {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source_ac("VIN", input, ground, bias, Complex::real(1.0));
    circuit.resistor("R1", input, output, resistance);
    circuit.diode("D1", output, ground, model);
    (circuit, output)
}

fn op_voltage(circuit: &Circuit, node: usize) -> f64 {
    circuit
        .operating_point_with_accuracy(AccuracyMode::Conservative)
        .unwrap_or_else(|failure| panic!("OP failed: {}", failure.error))
        .solution
        .voltage_at(node)
}

/// Diode admittance `gd + jwC` at the operating point, extracted from
/// the AC transfer `H = Vout/Vin` (unit probe): `Y = (1 - H) / (R H)`.
fn measured_admittance(circuit: &Circuit, frequency: f64, resistance: f64) -> Complex {
    let h = circuit.ac(frequency).unwrap().voltage("out").unwrap();
    // (1 - H) / (R H) by hand on real/imag parts.
    let num_re = 1.0 - h.re;
    let num_im = -h.im;
    let den_re = resistance * h.re;
    let den_im = resistance * h.im;
    let denom = den_re * den_re + den_im * den_im;
    Complex::new(
        (num_re * den_re + num_im * den_im) / denom,
        (num_im * den_re - num_re * den_im) / denom,
    )
}

// ---------------------------------------------------------------------
// (i) All-defaults legacy behaviour, end to end.
// ---------------------------------------------------------------------

#[test]
fn legacy_defaults_match_closed_forms_end_to_end() {
    let model = DiodeModel::default();
    assert_eq!(
        (
            model.rs, model.cjo, model.m, model.pb, model.tt, model.bv, model.ibv
        ),
        (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0),
        "completeness fields default off"
    );

    // OP: bare diode at 1 mA vs the uncapped closed form
    // `vt * ln(I/Is + 1)`, inside the Conservative Newton band
    // (`vntol + reltol * |vd|`, derived from AccuracySettings).
    let (circuit, out) = bare_diode(model, 1e-3);
    let vd = op_voltage(&circuit, out);
    let expected = vt_of(&model) * (1e-3 / model.saturation_current + 1.0).ln();
    let settings = AccuracyMode::Conservative.settings();
    let band = settings.vntol + settings.reltol * expected.abs();
    println!("legacy OP: vd={vd} expected={expected} band={band:e}");
    assert!(
        (vd - expected).abs() <= band,
        "legacy OP outside Newton band"
    );

    // AC conductance and noise PSD at the same bias fixture vs the
    // legacy closed forms at the measured operating point.
    let resistance = 1_000.0;
    let (circuit, output) = biased_diode(model, resistance, 0.5);
    let vd_op = circuit.operating_point().unwrap().voltage_at(output);
    let (current, gd) = (shock_current(vd_op, &model), shock_gd_stamp(vd_op, &model));
    let h = circuit.ac(1.0e3).unwrap().voltage("out").unwrap();
    let h_expected = 1.0 / (1.0 + resistance * gd);
    println!(
        "legacy AC: |H|={} expected={h_expected} gd={gd:e}",
        h.magnitude()
    );
    assert!(
        relative(h.magnitude(), h_expected) < 1e-6,
        "legacy AC conductance drifted"
    );
    let diode_psd = 2.0 * ELECTRON_CHARGE * current.abs() + 4.0 * BOLTZMANN * TEMPERATURE * gd;
    let transfer = 1.0 / (1.0 / resistance + gd);
    let expected_density =
        transfer * transfer * (4.0 * BOLTZMANN * TEMPERATURE / resistance + diode_psd);
    let actual = circuit
        .noise("out", "VIN", 1.0e3, 1.0e3, 1)
        .unwrap()
        .output_density[0];
    println!(
        "legacy noise: actual={actual:e} expected={expected_density:e} rel={:e}",
        relative(actual, expected_density)
    );
    assert!(
        relative(actual, expected_density) < 1e-6,
        "legacy noise drifted"
    );
}

// ---------------------------------------------------------------------
// (ii) Series resistance: implicit solution + terminal conductance.
// ---------------------------------------------------------------------

#[test]
fn series_resistance_matches_implicit_solution_and_terminal_gd() {
    let model = DiodeModel {
        rs: 100.0,
        ..DiodeModel::default()
    };

    // Forward OP point: forced 1 mA through the bare diode. The
    // internal voltage is the closed-form inversion
    // `vt * ln(I/Is + 1)` (below vcrit), and the terminal voltage
    // adds `I * RS`. Independent in-test implicit solution:
    // `solve_vj(vd) + RS * I = vd` at the forced current.
    let (circuit, out) = bare_diode(model, 1e-3);
    let vd = op_voltage(&circuit, out);
    let vj_closed = vt_of(&model) * (1e-3 / model.saturation_current + 1.0).ln();
    assert!(vj_closed < vcrit_of(&model), "fixture must stay uncapped");
    let expected = vj_closed + model.rs * 1e-3;
    let rel = relative(vd, expected);
    println!("RS OP: vd={vd} expected={expected} rel={rel:e} (vj={vj_closed})");
    assert!(
        rel <= 1e-9,
        "RS forward point must match the implicit solution to 1e-9 relative"
    );
    // Cross-check with the independent bisection solve at the
    // measured terminal voltage (recovers the forced current).
    let recovered = terminal_current(vd, &model);
    println!("RS OP recovered current={recovered:e} vs 1e-3");
    assert!(
        relative(recovered, 1e-3) < 1e-6,
        "implicit inversion mismatch"
    );

    // Terminal conductance vs finite difference of the in-test
    // implicit terminal current, and vs the AC-measured conductance.
    let resistance = 1_000.0;
    let vd_target = 0.67;
    let bias = vd_target + resistance * terminal_current(vd_target, &model);
    let (circuit, output) = biased_diode(model, resistance, bias);
    let vd_op = circuit.operating_point().unwrap().voltage_at(output);
    let gd_analytic = terminal_gd_stamp(vd_op, &model);
    let gd_junction = junction_gd_stamp(solve_vj(vd_op, &model), &model);
    let h = 1e-6;
    let gd_fd =
        (terminal_current(vd_op + h, &model) - terminal_current(vd_op - h, &model)) / (2.0 * h);
    println!(
        "RS gd: vd_op={vd_op} gd_term={gd_analytic:e} gd_junction={gd_junction:e} gd_fd={gd_fd:e}"
    );
    assert!(
        relative(gd_fd, gd_analytic) < 1e-6,
        "analytic terminal gd must match the FD of the implicit current"
    );
    assert!(
        gd_analytic < gd_junction,
        "RS must reduce the terminal conductance below the junction value"
    );
    let y = measured_admittance(&circuit, 1.0e3, resistance);
    println!("RS gd measured: {} vs analytic {gd_analytic:e}", y.re);
    assert!(
        relative(y.re, gd_analytic) < 1e-6,
        "AC-measured terminal gd must match the RS terminal derivative"
    );
}

// ---------------------------------------------------------------------
// (iv) Breakdown: knee, beyond-knee slope, RS interaction, cap.
// ---------------------------------------------------------------------

#[test]
fn breakdown_knee_beyond_knee_and_rs_interaction() {
    let model = DiodeModel {
        bv: 5.0,
        ibv: 1e-3,
        ..DiodeModel::default()
    };
    let vt = vt_of(&model);
    // Conservative Newton band at ~5 V plus the gmin-shunt shift
    // (`gmin * |vd| / gd_true`, gd_true >= ibv/vt at/after the knee):
    // both are << 1e-7 V here, so the band is solver-dominated.
    let band = 1e-7;
    // Points strictly past the knee (the branch is defined for
    // `Vj < -BV`; at exactly `-BV` its value is the limit `-IBV` from
    // below and the shockley-only value at the point itself, so no
    // forced current in the gap `(0, -IBV)` is used as a fixture).
    for offset_vt in [1.0, 5.0] {
        let vj_target = -model.bv - offset_vt * vt;
        let forced = junction_current(vj_target, &model);
        let (circuit, out) = bare_diode(model, forced);
        let vd = op_voltage(&circuit, out);
        println!("BV offset {offset_vt}: vd={vd} target={vj_target} forced={forced:e}");
        assert!(vd.is_finite() && vd < -model.bv, "must be past the knee");
        assert!(
            (vd - vj_target).abs() <= band,
            "breakdown OP must land on the analytic branch point"
        );
        assert!(
            relative(junction_current(vd, &model), forced) < 1e-6,
            "branch current at the OP must match the analytic branch"
        );
    }

    // RS interaction in breakdown: forced -2 mA, terminal voltage is
    // `Vj + RS * I` with `Vj` on the analytic breakdown branch
    // (in-test bisection for the junction voltage at that current).
    let rs_model = DiodeModel { rs: 10.0, ..model };
    let forced = -2.0e-3;
    let (mut lo, mut hi) = (-7.0, -model.bv);
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if junction_current(mid, &model) < forced {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let vj_expected = 0.5 * (lo + hi);
    let expected = vj_expected + rs_model.rs * forced;
    let (circuit, out) = bare_diode(rs_model, forced);
    let vd = op_voltage(&circuit, out);
    println!("BV+RS: vd={vd} expected={expected} (vj={vj_expected})");
    assert!(
        (vd - expected).abs() <= band,
        "RS breakdown terminal voltage mismatch"
    );
}

#[test]
fn breakdown_extreme_voltage_stays_finite_at_cap() {
    // Terminal voltage imposed at -1000 V: the breakdown exponent is
    // capped at `vcrit / vt`, so the branch current at the OP must be
    // the finite capped value, never inf/NaN.
    let model = DiodeModel {
        bv: 5.0,
        ibv: 1e-3,
        ..DiodeModel::default()
    };
    let mut circuit = Circuit::new();
    let out = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", out, ground, -1000.0);
    circuit.diode("D1", out, ground, model);
    let point = circuit
        .operating_point_with_accuracy(AccuracyMode::Conservative)
        .unwrap_or_else(|failure| panic!("extreme OP failed: {}", failure.error));
    let vd = point.solution.voltage_at(out);
    let branch = point.solution.branch_current(0);
    let analytic = junction_current(-1000.0, &model);
    println!("BV extreme: vd={vd} branch={branch:e} analytic Id(-1000)={analytic:e}");
    assert!(
        vd.is_finite() && branch.is_finite(),
        "extreme point must be finite"
    );
    assert!((vd + 1000.0).abs() < 1e-6, "source-imposed voltage");
    assert!(
        relative(branch.abs(), analytic.abs()) < 1e-3,
        "branch current must be the finite capped breakdown current"
    );
}

// ---------------------------------------------------------------------
// (iii) Charge: AC capacitance at bias points (+RS), transient
// charge conservation.
// ---------------------------------------------------------------------

fn charge_model() -> DiodeModel {
    DiodeModel {
        cjo: 2.0e-12,
        pb: 0.8,
        m: 0.5,
        tt: 1.0e-9,
        ..DiodeModel::default()
    }
}

#[test]
fn charge_capacitance_matches_ac_at_bias_points() {
    let frequency = 1.0e7;
    let omega = 2.0 * std::f64::consts::PI * frequency;
    let resistance = 1_000.0;
    let model = charge_model();
    for vd_target in [-0.5, 0.0, 0.3, 0.6] {
        let bias = vd_target + resistance * terminal_current(vd_target, &model);
        let (circuit, output) = biased_diode(model, resistance, bias);
        let vd_op = circuit.operating_point().unwrap().voltage_at(output);
        let (_, cap_analytic) = terminal_charge_and_capacitance(vd_op, &model);
        let gd_analytic = terminal_gd_stamp(vd_op, &model);
        let y = measured_admittance(&circuit, frequency, resistance);
        let cap_measured = y.im / omega;
        // FD slope of the analytic charge (formula self-check).
        let h = 1e-6;
        let cap_fd = (terminal_charge_and_capacitance(vd_op + h, &model).0
            - terminal_charge_and_capacitance(vd_op - h, &model).0)
            / (2.0 * h);
        println!(
            "C(vd={vd_target}): op={vd_op} C_meas={cap_measured:e} C_analytic={cap_analytic:e} \
             C_fd={cap_fd:e} gd_meas={:e} gd_analytic={gd_analytic:e}",
            y.re
        );
        assert!(
            relative(cap_fd, cap_analytic) < 1e-6,
            "analytic capacitance must be the Q-V slope"
        );
        assert!(
            relative(cap_measured, cap_analytic) < 1e-4,
            "AC-measured capacitance must match dQ/dVd at the operating point"
        );
        // Absolute-plus-relative: at reverse bias gd ~ 0 and the
        // extracted real part is roundoff at the `|Y|` scale.
        let gd_scale = gd_analytic.abs() + omega * cap_analytic.abs();
        assert!(
            (y.re - gd_analytic).abs() <= 1e-6 * gd_scale + 1e-18,
            "AC real admittance must stay the terminal conductance"
        );
    }

    // With RS the measured capacitance is `dQ/dVd` through the
    // implicit solve: `C_int / (1 + RS * gd_j_true)`.
    let rs_model = DiodeModel { rs: 100.0, ..model };
    let vd_target = 0.65;
    let bias = vd_target + resistance * terminal_current(vd_target, &rs_model);
    let (circuit, output) = biased_diode(rs_model, resistance, bias);
    let vd_op = circuit.operating_point().unwrap().voltage_at(output);
    let (_, cap_analytic) = terminal_charge_and_capacitance(vd_op, &rs_model);
    let y = measured_admittance(&circuit, frequency, resistance);
    let cap_measured = y.im / omega;
    println!("C with RS: op={vd_op} C_meas={cap_measured:e} C_analytic={cap_analytic:e}");
    assert!(
        relative(cap_measured, cap_analytic) < 1e-4,
        "RS terminal capacitance must include the dVj/dVd factor"
    );
}

#[test]
fn charge_transient_conserves_terminal_charge() {
    let model = DiodeModel {
        cjo: 10.0e-12,
        pb: 0.8,
        m: 0.5,
        ..DiodeModel::default()
    };
    let resistance = 100_000.0;
    let vd_final_target = 0.4;
    let v_final = vd_final_target + resistance * terminal_current(vd_final_target, &model);
    let step_time = 1.0e-6;
    let time_step = 1.0e-8;
    let stop = 20.0e-6;
    let build = |m: DiodeModel| {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VIN",
            input,
            ground,
            Waveform::Pwl {
                points: vec![
                    (0.0, 0.0),
                    (step_time - time_step, 0.0),
                    (step_time, v_final),
                    (stop, v_final),
                ],
            },
        );
        circuit.resistor("R1", input, output, resistance);
        circuit.diode("D1", output, ground, m);
        circuit
    };

    let solution = build(model).transient(time_step, stop).unwrap();
    let times = &solution.times;
    let vin = solution.trace("in").unwrap();
    let vout = solution.trace("out").unwrap();
    assert_eq!(times.len(), vout.len());
    // Charge integral: `int (I_R(t) - Id_cond(Vout(t))) dt` by
    // trapezoid over the output samples, vs the analytic terminal
    // charge difference between the settled endpoints. The backward-
    // Euler stamp conserves charge step-by-step for the numerical
    // trajectory itself; the trapezoid-vs-rectangle difference over
    // a settled, smooth tail is `O((h/tau)^2)` with
    // `tau = R * C(vd_final)` (~1.4 us here, h/tau ~ 7e-3), so a
    // 1e-3 relative band carries >10x margin over the derived scale.
    let mut integral = 0.0;
    for i in 1..times.len() {
        let integrand =
            |vin: f64, vout: f64| (vin - vout) / resistance - terminal_current(vout, &model);
        let f0 = integrand(vin[i - 1], vout[i - 1]);
        let f1 = integrand(vin[i], vout[i]);
        integral += 0.5 * (f0 + f1) * (times[i] - times[i - 1]);
    }
    let q_initial = terminal_charge_and_capacitance(vout[0], &model).0;
    let q_final = terminal_charge_and_capacitance(*vout.last().unwrap(), &model).0;
    let dq_analytic = q_final - q_initial;
    let rel = relative(integral, dq_analytic);
    let tau = resistance * terminal_charge_and_capacitance(vd_final_target, &model).1;
    println!(
        "tran charge: integral={integral:e} dQ={dq_analytic:e} rel={rel:e} \
         tau={tau:e} vout_final={} v_final={v_final}",
        vout.last().unwrap()
    );
    assert!(
        rel < 1e-3,
        "transient charge integral must conserve terminal charge (band from (h/tau)^2 scale)"
    );

    // The charge must actually slow the step: just after the step
    // the capacitated node is still far from its final value, while
    // the charge-free twin (identical conduction) has settled.
    let capless = build(DiodeModel::default())
        .transient(time_step, stop)
        .unwrap();
    let index = times
        .iter()
        .position(|&t| t >= step_time + 2.0 * time_step)
        .unwrap();
    let with_charge = vout[index];
    let without_charge = capless.trace("out").unwrap()[index];
    println!(
        "tran step response at +2h: with charge={with_charge} without={without_charge} \
         final={}",
        vout.last().unwrap()
    );
    assert!(
        with_charge < 0.5 * vd_final_target && without_charge > 0.9 * vd_final_target,
        "junction charge must delay the transient step"
    );
}

// ---------------------------------------------------------------------
// (v) Parser arms, refusals, area scaling. (Identity gate (vi) is in
// `src/simulate.rs` next to the fold it pins.)
// ---------------------------------------------------------------------

#[test]
fn parser_arms_refusals_and_area_scaling() {
    let (name, card) = parse_diode_model_card(
        ".model dmod D (IS=1e-14 N=1.1 XTI=2 RS=10 CJO=2p M=0.5 PB=0.8 TT=1n BV=5 IBV=1m)",
    )
    .unwrap();
    assert_eq!(name, "dmod");
    assert_eq!(card.emission, 1.1);
    assert_eq!(card.xti, 2.0);
    assert_eq!(
        (
            card.rs, card.cjo, card.m, card.pb, card.tt, card.bv, card.ibv
        ),
        (10.0, 2.0e-12, 0.5, 0.8, 1.0e-9, 5.0, 1.0e-3)
    );
    card.validate().unwrap();

    // EG stays refused by name (documented subset divergence).
    let error = parse_diode_model_card(".model dmod D (EG=1.11)").unwrap_err();
    assert!(error.0.contains("EG"), "{error}");
    // The named invalid combination: junction charge switch without a
    // usable built-in potential.
    let error = parse_diode_model_card(".model dmod D (CJO=2p)").unwrap_err();
    assert!(
        error
            .0
            .contains("built-in potential PB must be in (0, 10] when CJO > 0"),
        "{error}"
    );
    let error = parse_diode_model_card(".model dmod D (RS=-1)").unwrap_err();
    assert!(error.0.contains("series resistance RS"), "{error}");

    // Instance area scales the completeness fields: Is/CJO/IBV
    // multiply by the area, RS divides by it.
    let text = "diode detector\n.subckt top out 0\nI1 out 0 1m\nD1 out 0 dmod area=2\n.ends top\n";
    let netlist = SpiceParser::parse(text).unwrap();
    let (_, base_card) =
        parse_diode_model_card(".model dmod D (IS=1e-14 RS=10 CJO=2p PB=0.8 IBV=1m)").unwrap();
    let models = BTreeMap::from([("dmod".to_string(), base_card)]);
    let circuit = from_netlist(&netlist, &BTreeMap::new(), &models).unwrap();
    let bound = circuit
        .elements()
        .iter()
        .find_map(|element| match element {
            Element::Diode { model, .. } => Some(*model),
            _ => None,
        })
        .expect("bound diode element");
    assert_eq!(bound.saturation_current, 2.0e-14);
    assert_eq!(bound.rs, 5.0);
    assert_eq!(bound.cjo, 4.0e-12);
    assert_eq!(bound.ibv, 2.0e-3);
    assert_eq!(bound.pb, 0.8);
}

// ---------------------------------------------------------------------
// Noise with RS: the thermal term uses the terminal conductance.
// ---------------------------------------------------------------------

#[test]
fn noise_uses_terminal_conductance_with_rs() {
    let model = DiodeModel {
        rs: 100.0,
        ..DiodeModel::default()
    };
    let resistance = 1_000.0;
    let vd_target = 0.67;
    let bias = vd_target + resistance * terminal_current(vd_target, &model);
    let (circuit, output) = biased_diode(model, resistance, bias);
    let vd_op = circuit.operating_point().unwrap().voltage_at(output);
    let current = terminal_current(vd_op, &model);
    let gd_term = terminal_gd_stamp(vd_op, &model);
    let gd_junction = junction_gd_stamp(solve_vj(vd_op, &model), &model);
    // The fixture must discriminate: terminal vs junction conductance
    // differ by a large factor here (RS * gd_j >> 1).
    assert!(
        gd_term < 0.6 * gd_junction,
        "fixture must separate terminal from junction gd ({gd_term:e} vs {gd_junction:e})"
    );
    let diode_psd = 2.0 * ELECTRON_CHARGE * current.abs() + 4.0 * BOLTZMANN * TEMPERATURE * gd_term;
    let transfer = 1.0 / (1.0 / resistance + gd_term);
    let expected = transfer * transfer * (4.0 * BOLTZMANN * TEMPERATURE / resistance + diode_psd);
    let actual = circuit
        .noise("out", "VIN", 1.0e3, 1.0e3, 1)
        .unwrap()
        .output_density[0];
    println!(
        "RS noise: vd_op={vd_op} gd_term={gd_term:e} actual={actual:e} expected={expected:e} rel={:e}",
        relative(actual, expected)
    );
    assert!(
        relative(actual, expected) < 1e-6,
        "noise thermal term must use the RS terminal conductance"
    );
}

// ---------------------------------------------------------------------
// HB (and PAC through HB): diode charges are sampled, never dropped.
// ---------------------------------------------------------------------

fn hb_diode_circuit(model: DiodeModel, with_probe: bool) -> (Circuit, f64) {
    let period = 1.0e-6;
    let mut circuit = Circuit::new();
    let lo = circuit.node("lo");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "VLO",
        lo,
        ground,
        Waveform::Sine {
            offset: 0.5,
            amplitude: 0.1,
            frequency: 1.0 / period,
            delay: 0.0,
            damping: 0.0,
        },
    );
    if with_probe {
        circuit.voltage_source("VPROBE", lo, input, 0.0);
    } else {
        circuit.voltage_source("VSHORT", lo, input, 0.0);
    }
    circuit.resistor("R1", input, output, 10_000.0);
    circuit.diode("D1", output, ground, model);
    (circuit, period)
}

fn trace_coefficients(values: &[f64], harmonics: usize) -> Vec<f64> {
    let samples = values.len();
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

#[test]
fn hb_samples_diode_charge_and_pac_inherits_it() {
    let charged = DiodeModel {
        cjo: 20.0e-12,
        pb: 0.8,
        m: 0.5,
        tt: 1.0e-9,
        ..DiodeModel::default()
    };
    let free = DiodeModel::default();
    // Liberal, mirroring the existing biased-diode HB fixture
    // (`tests/hb.rs::diode_detector`): at tighter modes this
    // exponential fixture's tail gate refuses before the charge
    // path is exercised.
    let harmonics = 3;
    let (circuit, period) = hb_diode_circuit(charged, false);
    let solution = circuit
        .harmonic_balance(
            &HbOptions {
                period,
                harmonics,
                ..HbOptions::default()
            },
            AccuracyMode::Liberal,
        )
        .unwrap();
    println!(
        "HB charged: residual={:e} tail={:e} newton={}",
        solution.residual_ratio, solution.tail_ratio, solution.newton_iterations
    );
    assert!(
        solution.residual_ratio <= 1.0,
        "HB with diode charge must converge"
    );
    let samples = solution.samples_per_period;
    let hb_values = &solution.trace("out").unwrap()[..samples];
    let coeffs = trace_coefficients(hb_values, harmonics);
    let amp_charged = (coeffs[1] * coeffs[1] + coeffs[2] * coeffs[2]).sqrt();

    let (free_circuit, _) = hb_diode_circuit(free, false);
    let free_solution = free_circuit
        .harmonic_balance(
            &HbOptions {
                period,
                harmonics,
                ..HbOptions::default()
            },
            AccuracyMode::Liberal,
        )
        .unwrap();
    let free_coeffs = trace_coefficients(
        &free_solution.trace("out").unwrap()[..free_solution.samples_per_period],
        harmonics,
    );
    let amp_free = (free_coeffs[1] * free_coeffs[1] + free_coeffs[2] * free_coeffs[2]).sqrt();
    println!("HB fundamental: charged={amp_charged} free={amp_free}");
    assert!(
        amp_charged < 0.85 * amp_free,
        "diode junction charge must attenuate/phase the HB fundamental (sampled, not dropped)"
    );

    // HB vs settled transient over the last period. The transient is
    // backward Euler at h = period/1000, whose O(w h) scale is
    // ~0.6% of the swing; the 15%-of-range band is far inside the
    // phase error a dropped charge would cause (wRC ~ 2 here).
    let tran = circuit.transient(period / 1000.0, 20.0 * period).unwrap();
    let times = &tran.times;
    let vout = tran.trace("out").unwrap();
    let range = hb_values.iter().cloned().fold(f64::NEG_INFINITY, f64::max)
        - hb_values.iter().cloned().fold(f64::INFINITY, f64::min);
    let mut max_diff = 0.0f64;
    for (m, &hb_value) in hb_values.iter().enumerate() {
        let t = 19.0 * period + period * m as f64 / samples as f64;
        let index = times.partition_point(|&sample| sample <= t);
        let (t0, t1) = (times[index - 1], times[index]);
        let interp = vout[index - 1] + (vout[index] - vout[index - 1]) * (t - t0) / (t1 - t0);
        max_diff = max_diff.max((hb_value - interp).abs());
    }
    println!(
        "HB vs tran: max_diff={max_diff} range={range} rel={:e}",
        max_diff / range
    );
    assert!(
        max_diff <= 0.15 * range,
        "HB charged trajectory must agree with settled transient"
    );

    // PAC linearizes about the HB trajectory through the same
    // per-sample charge conversion: the carrier sideband at a
    // 2 MHz probe must differ between charged and charge-free cards.
    let pac_options = |harmonics: usize| PacOptions {
        period,
        harmonics,
        input_source: "VPROBE".to_string(),
        input_frequencies: vec![2.5e6],
    };
    let (pac_circuit, _) = hb_diode_circuit(charged, true);
    let pac_charged = pac_circuit
        .periodic_ac(&pac_options(3), AccuracyMode::Liberal)
        .unwrap();
    let (pac_free_circuit, _) = hb_diode_circuit(free, true);
    let pac_free = pac_free_circuit
        .periodic_ac(&pac_options(3), AccuracyMode::Liberal)
        .unwrap();
    let carrier_charged = pac_charged.value_at(0, 0, "out").unwrap().magnitude();
    let carrier_free = pac_free.value_at(0, 0, "out").unwrap().magnitude();
    println!(
        "PAC carrier 2.5MHz: charged={carrier_charged:e} free={carrier_free:e} \
         residuals={:e}/{:e}",
        pac_charged.residual_ratio, pac_free.residual_ratio
    );
    assert!(
        pac_charged.residual_ratio <= 1.0,
        "charged PAC must converge"
    );
    assert!(
        carrier_charged < 0.9 * carrier_free,
        "PAC must inherit the diode charge through the HB conversion"
    );
}
