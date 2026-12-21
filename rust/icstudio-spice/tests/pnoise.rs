//! Periodic-noise (PNoise) phase-0 spike gates G1-G3 (see
//! `src/pnoise.rs` for the formulation/conventions; the exact
//! signed-block adjoint-vs-forward gate G0 lives in that module's
//! unit tests because `pac_block_matrix` is crate-private by
//! design -- the external/public-API gates here are G1a/G1b/G2/G3
//! plus an exploratory WG attempt). Every gate prints its
//! measured values; bands are derived in-test at the assertion,
//! mirroring `tests/pac.rs`.
//!
//! G1a: zero-LO limit -- a saturation MOSFET stage at LO
//! amplitude `eps, eps/2, ...` (nominal T, `kt1 = ute = 0` cards,
//! flicker zeroed on both sides) tends to the OP `Circuit::noise`
//! density quadratically.
//! G1b: LTI circuit with a LARGE sine LO -- PNoise reproduces OP
//! noise at the same frequencies inside the GMIN-derived band
//! (pins the signed-frequency sum against double counting).
//! G2: intensity/trajectory sampling -- PSS-trajectory sample
//! doubling (the public-API M-vs-2M analogue) changes the
//! density by less than the PAC S4 Liberal band.
//! G3: positivity/integration -- full and diagonal densities are
//! non-negative, the cross-term fraction is sane, `integrate()`
//! is finite; metadata lists excluded classes by name.
//! WG: transient Welch PSD (seeded PWL pseudo-noise injection
//! at the MOSFET terminals, gamma-isolated predictions)
//! discriminates FULL from DIAG where they differ by ~2.9x.
//! F1/F2/G2F: flicker gates (POST convention; F1 zero-LO flicker
//! vs flicker-inclusive OP quadratically, F2 isolated-LO constant
//! -Id collapse to OP for both Cox variants, G2F sample-doubling
//! of the a(t) stream on the switching fixture), plus the KF=0
//! bit-identical regression gate and the AF<0 named rejection.
//! The F3 synthetic-kernel gate lives in `src/pnoise.rs` unit
//! tests (the kernel is crate-private).
//! IR gates (D1-PXF pair referral, phase-1 core): IR-G1b LTI
//! exact referred vs OP `input_referred`, IR-G1a zero-LO
//! referred quadratic, IR-F1/F2 flicker referred (zero-LO
//! quadratic; isolated-LO Level-1 global-Cox and BSIM4
//! card-Cox vs OP flicker-inclusive referred, with the KF=0
//! charge-stamp control), IR-G3 mixer algebra against the
//! public PXF/PNoise calls (honestly a tautology check:
//! the same forward machinery is recomputed through the
//! public API) plus referred(-1)/referred(0) discrimination,
//! IR-Z ground-output zero-gain named error, and IR-legacy
//! (referral off is bit-identical). The IR0 validation gate
//! lives in `src/pnoise.rs` unit tests.

use std::time::Instant;

use icstudio_models::{DeviceModel, DeviceModelPackage};
use icstudio_spice::{
    AccuracyMode, Circuit, Complex, DiodeModel, MosfetModel, NoiseParameters, PacTrajectory,
    PnoiseOptions, PnoiseSolution, PxfOptions, Waveform,
};

const BOLTZMANN: f64 = 1.380_649e-23;
const NOMINAL_T: f64 = 300.15;

/// Thermal-only noise parameters at nominal temperature (flicker
/// zeroed so the OP reference is the same thermal slice as
/// PNoise).
fn thermal_noise() -> NoiseParameters {
    NoiseParameters {
        flicker_kf: 0.0,
        ..NoiseParameters::default()
    }
}

/// Flicker-ON noise parameters (explicit KF/AF, defaults otherwise):
/// the POST flicker gates F1/F2 pass these to BOTH PNoise and the
/// OP `Circuit::noise` reference.
fn flicker_noise() -> NoiseParameters {
    NoiseParameters {
        flicker_kf: 1.0e-25,
        flicker_af: 1.0,
        ..NoiseParameters::default()
    }
}

fn pnoise_options_with(
    period: f64,
    harmonics: usize,
    output_node: &str,
    frequencies: &[f64],
    noise: NoiseParameters,
) -> PnoiseOptions {
    PnoiseOptions {
        period,
        harmonics,
        output_node: output_node.to_string(),
        output_frequencies: frequencies.to_vec(),
        noise,
        input_source: None,
        conversion_sideband: 0,
    }
}

fn pnoise_options(
    period: f64,
    harmonics: usize,
    output_node: &str,
    frequencies: &[f64],
) -> PnoiseOptions {
    PnoiseOptions {
        period,
        harmonics,
        output_node: output_node.to_string(),
        output_frequencies: frequencies.to_vec(),
        noise: thermal_noise(),
        input_source: None,
        conversion_sideband: 0,
    }
}

/// Referral-on options (D1-PXF pair): probe `p` and conversion
/// sideband `κ` named explicitly, never defaulted.
fn pnoise_options_referred(
    period: f64,
    harmonics: usize,
    output_node: &str,
    frequencies: &[f64],
    noise: NoiseParameters,
    probe: &str,
    kappa: i32,
) -> PnoiseOptions {
    PnoiseOptions {
        period,
        harmonics,
        output_node: output_node.to_string(),
        output_frequencies: frequencies.to_vec(),
        noise,
        input_source: Some(probe.to_string()),
        conversion_sideband: kappa,
    }
}

/// Saturation common-source stage on a sine LO at 1 MHz: 3.3 V
/// rail, 1 k drain resistor, bare Level-1 card (`kt1 = ute = 0`,
/// `gamma = 0` device-body coefficient -- distinct from the
/// noise `gamma`), W/L giving beta = 2e-3. At gate offset
/// 1.0 V the overdrive is 0.6 V; for the amplitudes used here
/// `Vds` stays above overdrive at every phase (saturation,
/// smooth `gm(t)`, no cutoff/triode kink). No load capacitor:
/// the drain node is algebraic.
fn mosfet_stage(amplitude: f64) -> (Circuit, f64) {
    mosfet_stage_with_flicker(amplitude, None, None)
}

/// [`mosfet_stage`] with per-device flicker card overrides on M1.
fn mosfet_stage_with_flicker(
    amplitude: f64,
    flicker_kf: Option<f64>,
    flicker_af: Option<f64>,
) -> (Circuit, f64) {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 3.3);
    circuit.voltage_waveform(
        "VIN",
        input,
        ground,
        Waveform::Sine {
            offset: 1.0,
            amplitude,
            frequency: 1.0e6,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("RD", vdd, output, 1_000.0);
    let model = MosfetModel {
        lambda: 0.02,
        gamma: 0.0,
        kt1: 0.0,
        ute: 0.0,
        flicker_kf,
        flicker_af,
        ..MosfetModel::nmos(0.4, 2.0e-6)
    };
    circuit.mosfet("M1", output, input, ground, ground, 1.0e-3, 1.0e-6, model);
    (circuit, 1.0e-6)
}

/// Switching saturation stage (`rs` source degeneration):
/// gate LO `0.4 + 0.6 sin` crosses threshold every period
/// (`gm(t) = 0` for half the period, saturated-gate expression
/// otherwise; `Vds` stays above overdrive when on, by the
/// 3.3 V/1 k drain design). No reactive element, so every
/// trajectory sample is the exact algebraic solution at its
/// grid time. Used by G2 (sharp `gm(t)` sampling) and WG
/// (large MOSFET-only cross terms via the source-degeneration
/// `gm(t)` coupling from the source terminal).
fn switching_stage(rs: f64) -> (Circuit, f64) {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let output = circuit.node("out");
    let src = circuit.node("src");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 3.3);
    circuit.voltage_waveform(
        "VIN",
        input,
        ground,
        Waveform::Sine {
            offset: 0.4,
            amplitude: 0.6,
            frequency: 1.0e6,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("RD", vdd, output, 1_000.0);
    circuit.resistor("RS", src, ground, rs);
    let model = MosfetModel {
        lambda: 0.02,
        gamma: 0.0,
        kt1: 0.0,
        ute: 0.0,
        ..MosfetModel::nmos(0.4, 2.0e-6)
    };
    circuit.mosfet("M1", output, input, src, ground, 1.0e-3, 1.0e-6, model);
    (circuit, 1.0e-6)
}

/// F2 fixture (Level-1): a DC-biased saturation MOSFET (gate DC
/// source `VG` = 1.0 V) plus a sine LO on an ISOLATED branch
/// (`VLO` -> `RLO` -> ground, sharing only ground with the MOSFET
/// branch), so `Id(t)`, `gm(t)` and every intensity are constant
/// along the trajectory while the circuit is genuinely periodic
/// (HB still carries the LO fundamental on the isolated node).
fn isolated_lo_level1_stage() -> (Circuit, f64) {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let gate = circuit.node("gate");
    let output = circuit.node("out");
    let lo = circuit.node("lo");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 3.3);
    circuit.voltage_source("VG", gate, ground, 1.0);
    circuit.voltage_waveform(
        "VLO",
        lo,
        ground,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 0.5,
            frequency: 1.0e6,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("RLO", lo, ground, 1_000.0);
    circuit.resistor("RD", vdd, output, 1_000.0);
    let model = MosfetModel {
        lambda: 0.02,
        gamma: 0.0,
        kt1: 0.0,
        ute: 0.0,
        ..MosfetModel::nmos(0.4, 2.0e-6)
    };
    circuit.mosfet("M1", output, gate, ground, ground, 1.0e-3, 1.0e-6, model);
    (circuit, 1.0e-6)
}

/// F2 fixture (BSIM4): the BSIM smoke card/bias of
/// `bsim_intensity_path_smoke` (gate DC 0.9 V instead of a gate
/// LO) plus the same isolated sine branch, at a 10 MHz LO.
fn isolated_lo_bsim_stage() -> (Circuit, f64) {
    isolated_lo_bsim_stage_with_flicker(None, None)
}

/// [`isolated_lo_bsim_stage`] with per-device flicker card
/// overrides on M1.
fn isolated_lo_bsim_stage_with_flicker(
    flicker_kf: Option<f64>,
    flicker_af: Option<f64>,
) -> (Circuit, f64) {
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
    let lo = circuit.node("lo");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    circuit.voltage_source("VG", gate, ground, 0.9);
    circuit.voltage_waveform(
        "VLO",
        lo,
        ground,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 0.5,
            frequency: 1.0e7,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("RLO", lo, ground, 1_000.0);
    circuit.resistor("RD", vdd, output, 2_000.0);
    circuit.capacitor("CL", output, ground, 5.0e-12);
    circuit.bsim4_mosfet("M1", output, gate, ground, ground, card);
    (circuit, 1.0e-7)
}

#[test]
fn g1a_zero_lo_limit_approaches_op_noise_quadratically() {
    // eps -> 0: the LO vanishes from the trajectory, J(t)/gm(t)
    // become constant, and PNoise must tend to OP noise
    // (G1b's LTI statement). The density is an even function of
    // the LO amplitude (eps -> -eps is a half-period phase
    // shift), so the deviation expands as a*eps^2 + O(eps^4):
    // successive halvings shrink it by ~4 (asserted within a
    // factor 2, i.e. [2, 8] -- the O(eps^4) correction at the
    // largest eps and any trajectory-rounding floor at the
    // smallest both live inside that factor). Nominal T
    // throughout and kt1 = ute = 0 cards, so the documented
    // OP-noise nominal-T gm inconsistency cannot enter: the
    // at-temperature evaluator and the nominal evaluator
    // coincide here. Flicker is zeroed on the OP side so both
    // sides are the thermal slice. The probe frequency
    // 1.3 MHz sits clear of the 1 MHz DC crossings.
    let frequency = 1.3e6;
    let amplitudes = [0.08, 0.04, 0.02, 0.01];
    let mut deviations: Vec<f64> = Vec::new();
    for &eps in &amplitudes {
        let (circuit, period) = mosfet_stage(eps);
        let started = Instant::now();
        let solution = circuit
            .periodic_noise(
                &pnoise_options(period, 5, "out", &[frequency]),
                AccuracyMode::Moderate,
            )
            .unwrap();
        let pnoise_time = started.elapsed().as_secs_f64();
        let op = circuit
            .noise_with_parameters("out", "VIN", frequency, frequency, 1, &thermal_noise())
            .unwrap();
        let op_density = op.output_density[0];
        let deviation = (solution.output_density[0] - op_density) / op_density;
        deviations.push(deviation);
        println!(
            "G1a eps={eps:e}: pnoise={:e} diag={:e} cross_frac={:e} op={op_density:e} \
             rel_dev={deviation:e} residual={:e} tail={:e} hb_residual={:e} \
             included={:?} excluded={:?} time={pnoise_time:e}s",
            solution.output_density[0],
            solution.diagonal_density[0],
            solution.cross_term_fraction[0],
            solution.residual_ratio,
            solution.tail_ratio,
            solution.hb_residual_ratio,
            solution.included_sources,
            solution.excluded_sources,
        );
        assert!(solution.residual_ratio <= 1.0);
        assert!(op_density > 0.0);
    }
    for pair in deviations.windows(2) {
        let (larger, smaller) = (pair[0].abs(), pair[1].abs());
        let ratio = larger / smaller;
        println!(
            "G1a shrink ratio: {larger:e} -> {smaller:e} = ratio {ratio:e} (quadratic theory 4)"
        );
        assert!(
            (2.0..=8.0).contains(&ratio),
            "deviation shrink ratio {ratio:e} outside factor-2 band around quadratic 4"
        );
    }
    // Cumulative: eps 0.08 -> 0.01 is three halvings, quadratic
    // shrink 64; assert at least half of that (32) so a mere
    // linear-or-constant error floor cannot pass.
    let cumulative = deviations[0].abs() / deviations[3].abs();
    println!(
        "G1a cumulative shrink eps=0.08 -> 0.01: {cumulative:e} (quadratic theory 64); \
         smallest-eps deviation = {:e}",
        deviations[3].abs()
    );
    assert!(
        cumulative >= 32.0,
        "cumulative shrink {cumulative:e} below half the quadratic 64"
    );
    assert!(
        deviations[3].abs() < deviations[0].abs(),
        "smallest-eps deviation must be the smallest"
    );
}

#[test]
fn g1b_large_lo_lti_circuit_matches_op_noise() {
    // Resistor-only network on a LARGE (2 V) 1 kHz sine LO: the
    // trajectory is genuinely periodic but J is constant
    // (no nonlinear device) and every intensity is constant, so
    // PNoise must reproduce OP noise exactly up to the GMIN
    // stamp difference (PAC S1 derivation: PAC/PNoise linear
    // stamps carry the 1e-12 S GMIN shunt on every node, the OP
    // complex matrix does not; against ~1e-3 S branch
    // admittances and O(1) transfers that perturbs a transfer by
    // ~gmin/|Y| ~ 1e-9 relative, a density by ~2e-9; band 5e-9
    // covers both with the S1 margin). Any signed-frequency
    // double counting (folding negative blocks in again as
    // conjugates) would appear as an O(1) density error here.
    const BAND: f64 = 5.0e-9;
    let frequencies = [300.0, 1_700.0];
    let mut circuit = Circuit::new();
    let lo = circuit.node("lo");
    let out = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_waveform(
        "VLO",
        lo,
        ground,
        Waveform::Sine {
            offset: 0.0,
            amplitude: 2.0,
            frequency: 1.0e3,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("R1", lo, out, 1_000.0);
    circuit.capacitor("C1", out, ground, 1.0e-6);
    circuit.resistor("R2", out, ground, 1_000.0);

    let started = Instant::now();
    let solution = circuit
        .periodic_noise(
            &pnoise_options(1.0e-3, 5, "out", &frequencies),
            AccuracyMode::Conservative,
        )
        .unwrap();
    let pnoise_time = started.elapsed().as_secs_f64();
    println!(
        "G1b: residual={:e} tail={:e} hb_newton={} hb_residual={:e} hb_tail={:e} samples={} \
         included={:?} excluded={:?} classes_in={:?} classes_out={:?} time={pnoise_time:e}s",
        solution.residual_ratio,
        solution.tail_ratio,
        solution.hb_newton_iterations,
        solution.hb_residual_ratio,
        solution.hb_tail_ratio,
        solution.samples_per_period,
        solution.included_sources,
        solution.excluded_sources,
        solution.included_source_classes,
        solution.excluded_source_classes,
    );
    assert!(solution.residual_ratio <= 1.0);
    assert_eq!(solution.included_sources, vec!["R1", "R2"]);
    assert_eq!(solution.included_source_count, 2);
    assert_eq!(solution.excluded_sources, vec!["C1"]);
    assert_eq!(solution.excluded_source_classes, vec!["capacitor"]);
    // Constant intensities: S~_q = 0 for q != 0, so full == diag
    // to rounding and the cross fraction is zero.
    let mut worst_rel = 0.0f64;
    for (index, &frequency) in frequencies.iter().enumerate() {
        let op = circuit
            .noise_with_parameters("out", "VLO", frequency, frequency, 1, &thermal_noise())
            .unwrap();
        let op_density = op.output_density[0];
        let rel = (solution.output_density[index] - op_density).abs() / op_density;
        let rel_diag = (solution.diagonal_density[index] - solution.output_density[index]).abs()
            / solution.output_density[index];
        worst_rel = worst_rel.max(rel);
        println!(
            "G1b f={frequency}: pnoise={:e} diag={:e} op={op_density:e} rel_dev={rel:e} \
             |diag-full|/full={rel_diag:e} cross_frac={:e}",
            solution.output_density[index],
            solution.diagonal_density[index],
            solution.cross_term_fraction[index],
        );
        assert!(op_density > 0.0);
        assert!(
            rel <= BAND,
            "f={frequency}: LTI PNoise-vs-OP relative deviation {rel:e} over GMIN band {BAND:e}"
        );
        assert!(
            rel_diag <= 1e-12,
            "constant intensities: diag must equal full, got rel {rel_diag:e}"
        );
    }
    println!("G1b summary: worst rel dev = {worst_rel:e} (band {BAND:e})");
}

#[test]
fn diode_zero_lo_limit_approaches_op_noise_quadratically() {
    // G1a-style zero-LO gate for the diode shot+thermal term: a
    // diode-to-ground stage (100 k bias resistor from the sine LO,
    // default Shockley card) biased at vd = 0.5 V, below
    // vcrit = 0.7299 V (asserted with the full LO amplitude as a
    // crude swing bound; the diode swing itself is ~0.09 * eps).
    // As eps -> 0 the trajectory, J(t) and the diode intensity
    // 2 q |Id(t)| + 4 k T gd(t) become constant and PNoise must
    // tend to the diode-inclusive OP noise density. The density is
    // even in eps, so the deviation shrinks ~4x per halving
    // (asserted in [2, 8] as in G1a). Nominal T throughout (the
    // at-temperature diode evaluator and the OP evaluator coincide
    // there, xti = 0 card); flicker zeroed on the OP side.
    // Conservative accuracy at H = 10: at Moderate/H = 5 the HB
    // trajectory tolerance perturbs one halving step (measured
    // shrink 8.84 at eps 0.02 -> 0.01, hb_residual 0.82), and the
    // Conservative tail gate refuses H = 5 on this fixture; at
    // Conservative/H = 10 the shrink ratios measure 4.03/4.01/4.00.
    let model = DiodeModel::default();
    let resistance = 100_000.0;
    let vd_target = 0.5;
    let vt = model.emission * model.thermal_voltage;
    let vcrit = vt * (vt / (2.0_f64.sqrt() * model.saturation_current)).ln();
    let exponential = (vd_target / vt).exp();
    let i_target = model.saturation_current * (exponential - 1.0);
    let g_target = model.saturation_current / vt * exponential;
    let offset = vd_target + i_target * resistance;
    println!(
        "diode zero-LO fixture: offset={offset:e} Id(0.5V)={i_target:e} \
         gd(0.5V)={g_target:e} vcrit={vcrit:e}"
    );
    assert!(
        vd_target + 0.04 < vcrit,
        "diode swing must stay below the evaluator cap: vd={vd_target} vcrit={vcrit:e}"
    );
    let frequency = 1.3e6;
    let amplitudes = [0.04, 0.02, 0.01, 0.005];
    let mut deviations: Vec<f64> = Vec::new();
    for &eps in &amplitudes {
        let mut circuit = Circuit::new();
        let input = circuit.node("in");
        let output = circuit.node("out");
        let ground = circuit.ground();
        circuit.voltage_waveform(
            "VIN",
            input,
            ground,
            Waveform::Sine {
                offset,
                amplitude: eps,
                frequency: 1.0e6,
                delay: 0.0,
                damping: 0.0,
            },
        );
        circuit.resistor("R1", input, output, resistance);
        circuit.diode("D1", output, ground, model);
        let solution = circuit
            .periodic_noise(
                &pnoise_options(1.0e-6, 10, "out", &[frequency]),
                AccuracyMode::Conservative,
            )
            .unwrap();
        assert_eq!(solution.included_sources, vec!["R1", "D1"]);
        assert_eq!(
            solution.included_source_classes,
            vec!["resistor thermal", "diode shot+thermal"]
        );
        let op = circuit
            .noise_with_parameters("out", "VIN", frequency, frequency, 1, &thermal_noise())
            .unwrap();
        let op_density = op.output_density[0];
        let deviation = (solution.output_density[0] - op_density) / op_density;
        deviations.push(deviation);
        println!(
            "diode zero-LO eps={eps:e}: pnoise={:e} diag={:e} cross_frac={:e} \
             op={op_density:e} rel_dev={deviation:e} residual={:e} tail={:e} \
             hb_residual={:e}",
            solution.output_density[0],
            solution.diagonal_density[0],
            solution.cross_term_fraction[0],
            solution.residual_ratio,
            solution.tail_ratio,
            solution.hb_residual_ratio,
        );
        assert!(solution.residual_ratio <= 1.0);
        assert!(op_density > 0.0 && solution.output_density[0] > 0.0);
    }
    for pair in deviations.windows(2) {
        let (larger, smaller) = (pair[0].abs(), pair[1].abs());
        let ratio = larger / smaller;
        println!(
            "diode zero-LO shrink ratio: {larger:e} -> {smaller:e} = ratio {ratio:e} \
             (quadratic theory 4)"
        );
        assert!(
            (2.0..=8.0).contains(&ratio),
            "deviation shrink ratio {ratio:e} outside factor-2 band around quadratic 4"
        );
    }
    let cumulative = deviations[0].abs() / deviations[3].abs();
    println!(
        "diode zero-LO cumulative shrink eps=0.04 -> 0.005: {cumulative:e} \
         (quadratic theory 64); smallest-eps deviation = {:e}",
        deviations[3].abs()
    );
    assert!(
        cumulative >= 32.0,
        "cumulative shrink {cumulative:e} below half the quadratic 64"
    );
    assert!(
        deviations[3].abs() < deviations[0].abs(),
        "smallest-eps deviation must be the smallest"
    );
}

#[test]
fn g2_intensity_sampling_pss_sample_doubling() {
    // Public-API M-vs-2M analogue (PAC S4): a SWITCHING fixture
    // (gate LO crossing threshold, RS = 500 ohm source
    // degeneration, H = 10) linearised about PSS trajectories
    // at 132, 264 and 528 samples/period, plus the HB
    // trajectory (M = 63 samples at H = 10, Liberal -- the
    // Moderate HB tail gate is not the subject here). The
    // fixture has no reactive/state element, so each PSS sample
    // is the exact algebraic solution at its grid time and the
    // sample-doubling changes isolate the sampling/aliasing
    // error of the conversion coefficients J~/C~ and the
    // intensity coefficients S~ (both DFT'd from the trajectory
    // samples at a gm(t) kink, harmonics decaying only
    // algebraically), exactly what S4's M-vs-2M conversion gate
    // measures in-crate (on the smooth saturation fixture the
    // same doubling is at rounding level, printed in earlier
    // spike runs: change ~2e-16). Band: the PAC S4 loosest
    // accuracy level, Liberal reltol 1e-3 -- if resampling moved
    // the density by more than that, the sample grid would
    // dominate every other error; successive changes must also
    // shrink (aliasing tail decaying with N).
    let frequency = 1.3e6;
    let (circuit, period) = switching_stage(500.0);
    let options = pnoise_options(period, 10, "out", &[frequency]);
    let hb = circuit
        .periodic_noise(&options, AccuracyMode::Liberal)
        .unwrap();
    let run_pss = |steps: usize| {
        circuit
            .periodic_noise_with_trajectory(
                &options,
                PacTrajectory::Pss {
                    steps_per_period: steps,
                },
                AccuracyMode::Moderate,
            )
            .unwrap()
    };
    let (n1, n2, n3) = (132usize, 264usize, 528usize);
    let p1 = run_pss(n1);
    let p2 = run_pss(n2);
    let p3 = run_pss(n3);
    for (label, sol) in [
        ("HB", &hb),
        ("PSS132", &p1),
        ("PSS264", &p2),
        ("PSS528", &p3),
    ] {
        println!(
            "G2 {label}: samples={} full={:e} diag={:e} cross_frac={:e} residual={:e} \
             tail={:e} hb_newton/shoot={} hb_residual={:e} phase={:e} pss_evals={}",
            sol.samples_per_period,
            sol.output_density[0],
            sol.diagonal_density[0],
            sol.cross_term_fraction[0],
            sol.residual_ratio,
            sol.tail_ratio,
            sol.hb_newton_iterations,
            sol.hb_residual_ratio,
            sol.trajectory_phase_time,
            sol.pss_period_evaluations,
        );
    }
    let change1 = (p2.output_density[0] - p1.output_density[0]).abs() / p2.output_density[0];
    let change2 = (p3.output_density[0] - p2.output_density[0]).abs() / p3.output_density[0];
    let hb_change = (p3.output_density[0] - hb.output_density[0]).abs() / p3.output_density[0];
    println!(
        "G2: PSS {n1}->{n2} relative density change = {change1:e}; \
         PSS {n2}->{n3} change = {change2:e} (band 1e-3 each); \
         HB(M=63) vs PSS{n3} change = {hb_change:e}"
    );
    assert!(
        change1 <= 1.0e-3 && change2 <= 1.0e-3,
        "PSS sample-doubling density changes {change1:e}/{change2:e} over S4 band 1e-3"
    );
    assert!(
        change2 <= change1,
        "sampling change must shrink under doubling: {change2:e} > {change1:e}"
    );
    assert!(
        hb_change <= 1.0e-3,
        "HB(M=63) vs PSS{n3} density change {hb_change:e} over S4 band 1e-3"
    );
}

#[test]
fn g3_positivity_integration_and_metadata() {
    // Full/diag densities >= 0 at every frequency, cross
    // fraction < 1 wherever full > 0 (diag > 0 there), and the
    // log-trapezoidal integral finite and positive. The
    // amplitude-0.3 saturation fixture has genuinely varying
    // gm(t), so this exercises the full-mode sum, not only the
    // constant-intensity collapse.
    let frequencies = [1.3e6, 2.3e6, 3.7e6];
    let (circuit, period) = mosfet_stage(0.3);
    let solution = circuit
        .periodic_noise(
            &pnoise_options(period, 5, "out", &frequencies),
            AccuracyMode::Moderate,
        )
        .unwrap();
    println!(
        "G3: residual={:e} tail={:e} cross_max={:e} included={:?} excluded={:?}",
        solution.residual_ratio,
        solution.tail_ratio,
        solution.cross_term_fraction_max,
        solution.included_sources,
        solution.excluded_sources,
    );
    assert!(solution.residual_ratio <= 1.0);
    assert_eq!(solution.included_sources, vec!["RD", "M1"]);
    assert_eq!(
        solution.included_source_classes,
        vec!["resistor thermal", "Level-1 MOSFET thermal"]
    );
    assert_eq!(solution.included_source_count, 2);
    assert_eq!(solution.excluded_source_count, 0);
    for (index, &frequency) in frequencies.iter().enumerate() {
        let full = solution.output_density[index];
        let diag = solution.diagonal_density[index];
        let frac = solution.cross_term_fraction[index];
        println!(
            "G3 f={frequency}: full={full:e} diag={diag:e} cross_frac={frac:e} \
             analytic_kT_scale={:e}",
            4.0 * BOLTZMANN * NOMINAL_T * 1_000.0
        );
        assert!(full.is_finite() && full >= 0.0, "full density {full:e}");
        assert!(diag.is_finite() && diag >= 0.0, "diag density {diag:e}");
        if full > 0.0 {
            assert!(frac < 1.0, "cross fraction {frac:e} must be < 1");
            assert!((full - diag) / full == frac || frac.is_finite());
        }
    }
    let integrated = solution.integrate();
    println!("G3: integrate() = {integrated:e} V^2 (finite, positive expected)");
    assert!(integrated.is_finite() && integrated > 0.0);

    // Included/excluded metadata on the biased diode detector
    // (PAC fixture shape): resistors and the diode (shot+thermal)
    // included, capacitor excluded by name/class. Liberal accuracy
    // (the Moderate HB tail gate refuses this fixture's spectrum,
    // as recorded in tests/pac.rs S2). This is the switching-diode
    // fixture: the diode voltage swings ~0.36..0.60 V along the
    // trajectory (below vcrit = 0.7299 V for the default card), so
    // the diode intensity genuinely varies per sample; the sanity
    // gate is finite, positive full/diagonal densities.
    let mut detector = Circuit::new();
    let input = detector.node("in");
    let output = detector.node("out");
    let ground = detector.ground();
    detector.voltage_waveform(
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
    detector.resistor("R1", input, output, 1_000.0);
    detector.diode("D1", output, ground, DiodeModel::default());
    detector.resistor("R2", output, ground, 1_000.0);
    detector.capacitor("C1", output, ground, 1.0e-7);
    let det_solution = detector
        .periodic_noise(
            &pnoise_options(1.0e-3, 5, "out", &[1_125.0]),
            AccuracyMode::Liberal,
        )
        .unwrap();
    println!(
        "G3 detector: full={:e} diag={:e} cross_frac={:e} residual={:e} included={:?} \
         excluded={:?} classes_in={:?} classes_out={:?}",
        det_solution.output_density[0],
        det_solution.diagonal_density[0],
        det_solution.cross_term_fraction[0],
        det_solution.residual_ratio,
        det_solution.included_sources,
        det_solution.excluded_sources,
        det_solution.included_source_classes,
        det_solution.excluded_source_classes,
    );
    assert_eq!(det_solution.included_sources, vec!["R1", "D1", "R2"]);
    assert_eq!(
        det_solution.included_source_classes,
        vec!["resistor thermal", "diode shot+thermal"]
    );
    assert_eq!(det_solution.included_source_count, 3);
    assert_eq!(det_solution.excluded_sources, vec!["C1"]);
    assert_eq!(det_solution.excluded_source_classes, vec!["capacitor"]);
    assert_eq!(det_solution.excluded_source_count, 1);
    assert!(
        det_solution.output_density[0] > 0.0
            && det_solution.output_density[0].is_finite()
            && det_solution.diagonal_density[0] > 0.0
            && det_solution.diagonal_density[0].is_finite(),
        "switching diode detector intensities must sample to finite \
         positive densities: full={:e} diag={:e}",
        det_solution.output_density[0],
        det_solution.diagonal_density[0]
    );
}

#[test]
fn bsim_intensity_path_smoke() {
    // BSIM4-subset intensity branch (`bsim4_operating_point` on
    // the scaled demo card of tests/hb.rs: width x500, u0 /500,
    // charge-bearing, gate swing 0.85-0.95 V above threshold):
    // a positive finite density, the BSIM class in the
    // metadata, and a positive MOSFET-only contribution by
    // gamma isolation (gm > 0 at every sample, so the BSIM
    // thermal intensity is genuinely exercised, not zeroed).
    let mut card = match DeviceModelPackage::open_demo_bsim4().device("nmos") {
        Some(DeviceModel::Bsim4(card)) => *card,
        other => panic!("open_demo_bsim4 must declare an nmos card: {other:?}"),
    };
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
            offset: 0.9,
            amplitude: 0.05,
            frequency: 1.0e7,
            delay: 0.0,
            damping: 0.0,
        },
    );
    circuit.resistor("RD", vdd, output, 2_000.0);
    circuit.capacitor("CL", output, ground, 5.0e-12);
    circuit.bsim4_mosfet("M1", output, input, ground, ground, card);

    let options = pnoise_options(1.0e-7, 10, "out", &[1.25e7]);
    let solution = circuit
        .periodic_noise(&options, AccuracyMode::Moderate)
        .unwrap();
    let mut gamma0 = options.clone();
    gamma0.noise.gamma = 0.0;
    let resistors_only = circuit
        .periodic_noise(&gamma0, AccuracyMode::Moderate)
        .unwrap();
    let mos_full = solution.output_density[0] - resistors_only.output_density[0];
    println!(
        "BSIM smoke: full={:e} diag={:e} cross_frac={:e} residual={:e} tail={:e} \
         MOS-only full={mos_full:e} included={:?} classes={:?} excluded={:?}",
        solution.output_density[0],
        solution.diagonal_density[0],
        solution.cross_term_fraction[0],
        solution.residual_ratio,
        solution.tail_ratio,
        solution.included_sources,
        solution.included_source_classes,
        solution.excluded_sources,
    );
    assert!(solution.residual_ratio <= 1.0);
    assert!(solution.output_density[0] > 0.0 && solution.output_density[0].is_finite());
    assert_eq!(solution.included_sources, vec!["RD", "M1"]);
    assert!(
        solution
            .included_source_classes
            .contains(&"BSIM4 MOSFET thermal".to_string()),
        "{:?}",
        solution.included_source_classes
    );
    assert_eq!(solution.excluded_sources, vec!["CL"]);
    assert!(
        mos_full > 0.0,
        "BSIM thermal intensity must contribute positively, got {mos_full:e}"
    );
}

#[test]
fn wg_welch_transient_discriminates_full_vs_diag() {
    // WG (exploratory, bounded): does a time-domain Welch PSD
    // discriminate the FULL density from the DIAG density where
    // they differ materially?
    //
    // Fixture: switching_degeneration stage, RS = 2000 ohm
    // (gate offset 0.4 V, amplitude 0.6 V: gm(t) = 0 for half
    // the period, saturated expression otherwise; source
    // degeneration makes the drain-source noise injection mix
    // strongly through the gm(t) source-terminal coupling). At
    // H = 10 the MOSFET-only cross fraction is large negative
    // (printed below: diag roughly 2.9x full), while the
    // resistor contributions (constant intensities, full ==
    // diag) are separated out exactly by a second PNoise run
    // with gamma = 0 -- same trajectory, same transfers, only
    // the MOSFET intensity zeroed -- so the predictions under
    // test are full_MOS = full(gamma) - full(gamma=0) and
    // diag_MOS likewise. (The task text says injection "at a
    // resistor"; a resistor's own intensity is constant and
    // cannot generate cross terms to discriminate, so the
    // injection is at the MOSFET drain-source terminals -- the
    // modelled source whose intensity genuinely varies --
    // which is the only location whose full/diag predictions
    // the public API returns.)
    //
    // Transient harness: a dense PWL current source in parallel
    // with M1 (drain -> source) injects seeded Gaussian samples
    // n_k with variance A^2 * s(phase_k) / (2h), where
    // s(t) = 4 k T gamma gm(t) is the clean-trajectory MOSFET
    // intensity (gm replicated from the Level-1 saturation/
    // triode formulas at clean-run voltages), h = T/100 is the
    // transient step, and A = 100 is a linearity-preserving
    // scale (output perturbation ~1e-3 of the LO swing; Welch
    // results are divided by A^2). Calibration: independent
    // samples of variance sigma^2 held over a step have
    // one-sided low-frequency PSD 2 sigma^2 h, hence
    // sigma^2 = A^2 s / (2h) reproduces the one-sided
    // intensity s. The deterministic periodic output is
    // subtracted per phase from a clean run, the residual is
    // segmented into 4-period Hann segments (probe 1.25 MHz =
    // bin 5 exactly), and the Welch mean/SEM/CI are printed
    // against both predictions. The circuit is algebraic (no
    // reactive element), so transient samples are exact
    // algebraic responses at their grid times and successive
    // residual samples are independent.
    //
    // Decision rule (predeclared here): WG discriminates in
    // favour of FULL if the mean +/- 2*SEM interval contains
    // full_MOS and excludes diag_MOS; in favour of DIAG
    // symmetrically. Failure to discriminate does not block
    // the spike (it is exploratory) but is reported as the
    // evidence for defaulting surfaces to the diagonal
    // density with the fraction reported; discrimination in
    // favour of full is the evidence for enabling full.
    fn level1_gm(vg: f64, vd: f64, vs: f64) -> f64 {
        // Level-1 primitive of the fixture card (beta = kp*W/L
        // = 2e-3, lambda = 0.02, Vth = 0.4, body gamma = 0):
        // cutoff / triode / saturation gm as in the engine.
        let beta = 2.0e-3;
        let vgs = vg - vs;
        let vds = vd - vs;
        let overdrive = vgs - 0.4;
        if overdrive <= 0.0 {
            0.0
        } else if vds < overdrive {
            beta * vds * (1.0 + 0.02 * vds)
        } else {
            beta * overdrive * (1.0 + 0.02 * vds)
        }
    }
    fn next_u64(state: &mut u64) -> u64 {
        // xorshift64*
        let mut x = *state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        *state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn next_gaussian(state: &mut u64, spare: &mut Option<f64>) -> f64 {
        if let Some(value) = spare.take() {
            return value;
        }
        let u1 = ((next_u64(state) >> 11) as f64 + 0.5) * (1.0 / 9007199254740992.0);
        let u2 = (next_u64(state) >> 11) as f64 * (1.0 / 9007199254740992.0);
        let radius = (-2.0 * u1.ln()).sqrt();
        let angle = 2.0 * std::f64::consts::PI * u2;
        *spare = Some(radius * angle.sin());
        radius * angle.cos()
    }

    let period = 1.0e-6;
    let steps_per_period = 100usize;
    let h = period / steps_per_period as f64;
    let probe = 1.25e6;
    let (prediction_circuit, _) = switching_stage(2_000.0);
    let options = pnoise_options(period, 10, "out", &[probe]);
    let mos_predictions = |steps: usize| -> (f64, f64) {
        let trajectory = PacTrajectory::Pss {
            steps_per_period: steps,
        };
        let full = prediction_circuit
            .periodic_noise_with_trajectory(&options, trajectory, AccuracyMode::Moderate)
            .unwrap();
        let mut gamma0_options = options.clone();
        gamma0_options.noise.gamma = 0.0;
        let resistors_only = prediction_circuit
            .periodic_noise_with_trajectory(&gamma0_options, trajectory, AccuracyMode::Moderate)
            .unwrap();
        (
            full.output_density[0] - resistors_only.output_density[0],
            full.diagonal_density[0] - resistors_only.diagonal_density[0],
        )
    };
    let (full_mos_528, diag_mos_528) = mos_predictions(528);
    let (full_mos, diag_mos) = mos_predictions(1056);
    let prediction_change = (full_mos - full_mos_528).abs() / full_mos;
    println!(
        "WG predictions (MOSFET-only, gamma-isolated): full={full_mos:e} diag={diag_mos:e} \
         diag/full={:e} cross_frac_MOS={:e}; PSS528 full={full_mos_528:e} diag={diag_mos_528:e} \
         prediction change 528->1056 = {prediction_change:e}",
        diag_mos / full_mos,
        (full_mos - diag_mos) / full_mos,
    );
    assert!(full_mos > 0.0 && diag_mos > full_mos * 1.5);

    // Clean run: deterministic periodic output + gm per phase.
    let settle_periods = 5usize;
    let collect_periods = 256usize;
    let segment_periods = 4usize;
    let clean = prediction_circuit
        .transient(h, (settle_periods + 2) as f64 * period)
        .unwrap();
    let clean_start = (settle_periods + 1) * steps_per_period;
    let det_out: Vec<f64> =
        clean.trace("out").unwrap()[clean_start..clean_start + steps_per_period].to_vec();
    let gm_phase: Vec<f64> = (0..steps_per_period)
        .map(|phase| {
            let index = clean_start + phase;
            level1_gm(
                clean.trace("in").unwrap()[index],
                clean.trace("out").unwrap()[index],
                clean.trace("src").unwrap()[index],
            )
        })
        .collect();
    let prev_start = settle_periods * steps_per_period;
    let periodicity_gap = (0..steps_per_period)
        .map(|phase| {
            (clean.trace("out").unwrap()[prev_start + phase]
                - clean.trace("out").unwrap()[clean_start + phase])
                .abs()
        })
        .fold(0.0f64, f64::max);
    let (gm_min, gm_max) = gm_phase
        .iter()
        .fold((f64::INFINITY, 0.0f64), |(lo, hi), g| {
            (lo.min(*g), hi.max(*g))
        });
    println!(
        "WG clean run: periodicity gap (max |y(t+T)-y(t)|) = {periodicity_gap:e} V; \
         gm range [{gm_min:e}, {gm_max:e}] S"
    );

    // Noisy run: seeded PWL injection at the MOSFET terminals.
    let scale = 100.0f64;
    let gamma = NoiseParameters::default().gamma;
    let total_periods = settle_periods + collect_periods;
    let total_steps = total_periods * steps_per_period;
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut spare: Option<f64> = None;
    let mut points: Vec<(f64, f64)> = Vec::with_capacity(total_steps + 1);
    for k in 0..=total_steps {
        let phase = k % steps_per_period;
        let s_t = 4.0 * BOLTZMANN * NOMINAL_T * gamma * gm_phase[phase];
        assert!(s_t >= 0.0);
        let sigma = scale * (s_t / (2.0 * h)).sqrt();
        let value = sigma * next_gaussian(&mut state, &mut spare);
        points.push((k as f64 * h, value));
    }
    let waveform = Waveform::pwl(points).unwrap();
    let (mut noisy_circuit, _) = switching_stage(2_000.0);
    let out_node = noisy_circuit.node("out");
    let src_node = noisy_circuit.node("src");
    noisy_circuit.current_waveform("INJ", out_node, src_node, waveform);
    let started = Instant::now();
    let noisy = noisy_circuit
        .transient(h, total_periods as f64 * period)
        .unwrap();
    let tran_time = started.elapsed().as_secs_f64();
    let y = noisy.trace("out").unwrap();
    println!(
        "WG noisy tran: {} samples in {tran_time:e}s; first/last times {:e} {:e}",
        y.len(),
        noisy.times.first().copied().unwrap_or(f64::NAN),
        noisy.times.last().copied().unwrap_or(f64::NAN),
    );

    // Welch: subtract deterministic per-phase output, Hann
    // segments of 4 periods, DFT at bin 5 (= 1.25 MHz).
    let segment_samples = segment_periods * steps_per_period;
    let window: Vec<f64> = (0..segment_samples)
        .map(|j| 0.5 - 0.5 * (2.0 * std::f64::consts::PI * j as f64 / segment_samples as f64).cos())
        .collect();
    let window_power: f64 = window.iter().map(|w| w * w).sum();
    let bin = 5usize;
    assert!((probe * segment_samples as f64 * h - bin as f64).abs() < 1e-9);
    let mut segment_psds: Vec<f64> = Vec::new();
    let first_sample = settle_periods * steps_per_period;
    for segment in 0..(collect_periods / segment_periods) {
        let start = first_sample + segment * segment_samples;
        let mut accum = Complex::ZERO;
        for (j, &w) in window.iter().enumerate() {
            let index = start + j;
            let residual = y[index] - det_out[index % steps_per_period];
            let angle =
                -2.0 * std::f64::consts::PI * bin as f64 * j as f64 / segment_samples as f64;
            accum = accum + Complex::new(w * residual, 0.0) * Complex::polar(1.0, angle);
        }
        let psd = 2.0 * h * accum.abs_squared() / window_power / (scale * scale);
        segment_psds.push(psd);
    }
    let count = segment_psds.len() as f64;
    let mean = segment_psds.iter().sum::<f64>() / count;
    let variance = segment_psds
        .iter()
        .map(|value| (value - mean) * (value - mean))
        .sum::<f64>()
        / (count - 1.0);
    let sem = (variance / count).sqrt();
    let (ci_lo, ci_hi) = (mean - 2.0 * sem, mean + 2.0 * sem);
    let contains = |value: f64| value >= ci_lo && value <= ci_hi;
    // WG is enabled as a gate here only because the printed
    // margin is wide (see the run output recorded with the
    // spike: CI contains full near its centre and excludes
    // diag by a factor >2 beyond the interval end); the
    // !discriminates_diag assert is kept as the stronger
    // stop-condition.
    let discriminates_full = contains(full_mos) && !contains(diag_mos);
    let discriminates_diag = contains(diag_mos) && !contains(full_mos);
    println!(
        "WG Welch: segments={} mean={mean:e} std={:e} sem={sem:e} rel_sem={:e} \
         CI95=[{ci_lo:e}, {ci_hi:e}] (width/mean {:e}); full_MOS={full_mos:e} \
         diag_MOS={diag_mos:e}; discriminates_full={discriminates_full} \
         discriminates_diag={discriminates_diag}",
        segment_psds.len(),
        variance.sqrt(),
        sem / mean,
        (ci_hi - ci_lo) / mean,
    );
    println!(
        "WG decision input: {}",
        if discriminates_full {
            "Welch CI contains FULL and excludes DIAG -> enable full-mode evidence"
        } else if discriminates_diag {
            "Welch CI contains DIAG and excludes FULL -> evidence against full (STOP/report)"
        } else {
            "Welch CI does not discriminate -> default DIAG with fraction reported"
        }
    );
    assert!(mean.is_finite() && mean > 0.0);
    assert!(
        !discriminates_diag,
        "WG evidence favours DIAG over FULL (mean {mean:e}, CI [{ci_lo:e}, {ci_hi:e}], full {full_mos:e}, diag {diag_mos:e})"
    );
    assert!(
        discriminates_full,
        "WG Welch CI [{ci_lo:e}, {ci_hi:e}] (mean {mean:e}) does not contain full_MOS \
         {full_mos:e} while excluding diag_MOS {diag_mos:e}"
    );
}

#[test]
fn pnoise_named_rejections() {
    let (circuit, period) = mosfet_stage(0.05);
    // Blank output node (no default in the spike core).
    let error = circuit
        .periodic_noise(
            &pnoise_options(period, 5, "", &[1.3e6]),
            AccuracyMode::Moderate,
        )
        .expect_err("blank output node must be rejected");
    println!("PNoise blank-output rejection: {error}");
    assert!(
        error.to_string().contains("output_node is required"),
        "{error}"
    );

    // Unknown output node, listing the available nodes.
    let error = circuit
        .periodic_noise(
            &pnoise_options(period, 5, "NOPE", &[1.3e6]),
            AccuracyMode::Moderate,
        )
        .expect_err("unknown output node must be rejected");
    let message = error.to_string();
    println!("PNoise unknown-node rejection: {message}");
    assert!(message.contains("output_node 'NOPE'"), "{message}");
    assert!(message.contains("out"), "{message}");

    // DC crossing: f = 2*f0 puts sideband k = -2 at DC.
    let error = circuit
        .periodic_noise(
            &pnoise_options(period, 5, "out", &[2.0e6]),
            AccuracyMode::Moderate,
        )
        .expect_err("DC-crossing frequency must be rejected");
    let message = error.to_string();
    println!("PNoise DC-crossing rejection: {message}");
    assert!(message.contains("PNoise input frequency"), "{message}");
    assert!(message.contains("crosses DC"), "{message}");
    assert!(message.contains("k = -2"), "{message}");

    // Points cap: 65 frequencies.
    let many: Vec<f64> = (0..65).map(|i| 1.1e6 + 137.0 * i as f64).collect();
    let error = circuit
        .periodic_noise(
            &pnoise_options(period, 5, "out", &many),
            AccuracyMode::Moderate,
        )
        .expect_err("65 points must be rejected by the 64 cap");
    let message = error.to_string();
    println!("PNoise points-cap rejection: {message}");
    assert!(message.contains("exceeds the cap 64"), "{message}");

    // Non-positive / non-finite frequencies.
    for bad in [0.0, -10.0, f64::NAN, f64::INFINITY] {
        let error = circuit
            .periodic_noise(
                &pnoise_options(period, 5, "out", &[bad]),
                AccuracyMode::Moderate,
            )
            .expect_err("bad frequency must be rejected");
        assert!(error.to_string().contains("finite and positive"), "{error}");
    }
}

#[test]
fn f1_flicker_zero_lo_limit_approaches_op_noise_quadratically() {
    // F1 (flicker analogue of G1a): same saturation stage and
    // eps-halving ladder, extended down to eps = 3.9e-5, with
    // flicker ON (explicit KF/AF) on BOTH sides -- PNoise (POST)
    // against the flicker-inclusive OP `Circuit::noise` density.
    // Nominal T, kt1 = ute = 0 cards, so the at-temperature and
    // nominal evaluators coincide. The deviation is even in eps,
    // hence quadratic (ratio ~4 per halving, asserted in [2, 8]
    // as in G1a; at the smallest eps the quadratic term reaches
    // the GMIN floor scale and the last ratio prints 6.14, still
    // inside the band). Smallest-eps agreement band: the G1b
    // GMIN-derived 5e-9 (1e-12 S shunt against ~1e-3 S branches
    // perturbs a transfer by ~1e-9 relative, a density by ~2e-9,
    // band 5e-9 covers both -- see G1b). Flicker dominates this
    // fixture by ~50x over thermal at the probe (printed), so
    // the gate really exercises the POST kernel, not the white
    // slice already pinned by G1a.
    const GMIN_BAND: f64 = 5.0e-9;
    let frequency = 1.3e6;
    let amplitudes = [
        0.08,
        0.04,
        0.02,
        0.01,
        0.005,
        0.0025,
        0.00125,
        0.000625,
        0.0003125,
        0.00015625,
        0.000078125,
        3.90625e-5,
    ];
    let mut deviations: Vec<f64> = Vec::new();
    for &eps in &amplitudes {
        let (circuit, period) = mosfet_stage(eps);
        let noise = flicker_noise();
        let solution = circuit
            .periodic_noise(
                &pnoise_options_with(period, 5, "out", &[frequency], noise),
                AccuracyMode::Moderate,
            )
            .unwrap();
        let op = circuit
            .noise_with_parameters("out", "VIN", frequency, frequency, 1, &noise)
            .unwrap();
        let op_density = op.output_density[0];
        let deviation = (solution.output_density[0] - op_density) / op_density;
        deviations.push(deviation);
        println!(
            "F1 eps={eps:e}: pnoise={:e} diag={:e} cross={:e} op={op_density:e} \
             rel_dev={deviation:e} residual={:e} tail={:e} hb_residual={:e} classes={:?}",
            solution.output_density[0],
            solution.diagonal_density[0],
            solution.cross_term_fraction[0],
            solution.residual_ratio,
            solution.tail_ratio,
            solution.hb_residual_ratio,
            solution.included_source_classes,
        );
        assert!(solution.residual_ratio <= 1.0);
        assert!(op_density > 0.0);
        assert_eq!(
            solution.included_source_classes,
            vec!["resistor thermal", "Level-1 MOSFET thermal+flicker"],
            "KF>0 must switch the MOSFET class to thermal+flicker"
        );
    }
    for pair in deviations.windows(2) {
        let ratio = pair[0].abs() / pair[1].abs();
        println!(
            "F1 shrink ratio: {:e} -> {:e} = {:e} (quadratic theory 4)",
            pair[0].abs(),
            pair[1].abs(),
            ratio
        );
        assert!(
            (2.0..=8.0).contains(&ratio),
            "F1 deviation shrink ratio {ratio:e} outside factor-2 band around quadratic 4"
        );
    }
    let cumulative = deviations[0].abs() / deviations[11].abs();
    println!(
        "F1 cumulative shrink eps=0.08 -> 3.90625e-5: {cumulative:e}; \
         smallest-eps deviation = {:e} (GMIN band {GMIN_BAND:e})",
        deviations[11].abs()
    );
    assert!(
        cumulative >= 32.0,
        "F1 cumulative shrink {cumulative:e} below half the quadratic 64 \
         of the first three halvings (full ladder is far larger)"
    );
    assert!(
        deviations[11].abs() <= GMIN_BAND,
        "F1 smallest-eps deviation {:e} over the GMIN-derived band {GMIN_BAND:e}",
        deviations[11].abs()
    );
}

#[test]
fn f2_flicker_isolated_lo_matches_op_noise() {
    // F2: LTI + isolated LO. The MOSFET is DC-biased and the sine
    // LO sits on a branch sharing only ground, so Id/gm/intensities
    // are constant along the trajectory: the POST kernel collapses
    // to its r = 0 term |Z(f)|^2 s/f and must reproduce the OP
    // flicker-inclusive density. Level-1 band: the G1b
    // GMIN-derived 5e-9, Conservative accuracy. The Level-1
    // fixture uses an explicit non-default global Cox (0.008
    // F/m^2, both sides) so the match pins the global-Cox path;
    // the BSIM4 fixture below pins the card-Cox path. Each
    // variant also asserts flicker dominance over the KF=0 OP
    // density at the lowest probe (printed ratio > 100), so the
    // matched quantity really is flicker, not thermal.
    const GMIN_BAND: f64 = 5.0e-9;
    let frequencies = [2_000.0, 17_000.0, 1.3e6];
    let (circuit, period) = isolated_lo_level1_stage();
    let mut noise = flicker_noise();
    noise.oxide_capacitance = 0.008;
    let solution = circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &frequencies, noise),
            AccuracyMode::Conservative,
        )
        .unwrap();
    println!(
        "F2-L1: residual={:e} tail={:e} hb_res={:e} classes={:?} included={:?}",
        solution.residual_ratio,
        solution.tail_ratio,
        solution.hb_residual_ratio,
        solution.included_source_classes,
        solution.included_sources,
    );
    assert_eq!(
        solution.included_source_classes,
        vec!["resistor thermal", "Level-1 MOSFET thermal+flicker"]
    );
    assert!(solution.residual_ratio <= 1.0);
    for (i, &f) in frequencies.iter().enumerate() {
        let op = circuit
            .noise_with_parameters("out", "VG", f, f, 1, &noise)
            .unwrap();
        let opd = op.output_density[0];
        let rel = (solution.output_density[i] - opd).abs() / opd;
        let rel_diag = (solution.diagonal_density[i] - solution.output_density[i]).abs()
            / solution.output_density[i];
        println!(
            "F2-L1 f={f}: pnoise={:e} diag={:e} op={opd:e} rel={rel:e} \
             |diag-full|/full={rel_diag:e} cross={:e}",
            solution.output_density[i],
            solution.diagonal_density[i],
            solution.cross_term_fraction[i],
        );
        assert!(opd > 0.0);
        assert!(
            rel <= GMIN_BAND,
            "F2-L1 f={f}: rel dev {rel:e} over GMIN band {GMIN_BAND:e}"
        );
        assert!(
            rel_diag <= 1.0e-12,
            "F2-L1: constant a/J must give diag == full, rel {rel_diag:e}"
        );
    }
    let op_thermal = circuit
        .noise_with_parameters(
            "out",
            "VG",
            frequencies[0],
            frequencies[0],
            1,
            &thermal_noise(),
        )
        .unwrap();
    let dominance = solution.output_density[0] / op_thermal.output_density[0];
    println!(
        "F2-L1 flicker dominance at {} Hz: flicker-on {:e} / KF=0 OP {:e} = {dominance:e}",
        frequencies[0], solution.output_density[0], op_thermal.output_density[0]
    );
    assert!(
        dominance > 100.0,
        "F2-L1 must exercise flicker, ratio {dominance:e}"
    );
    // BSIM variant. Band 1e-8: the GMIN-derived 5e-9 of G1b
    // widened 2x for the BSIM intrinsic-charge displacement
    // stamped in the HB/PAC block matrix but absent from the
    // conductive-only OP AC matrix (documented in lib.rs
    // `complex_matrix`), plus the OP Moderate operating-point
    // tolerance. Probes are at 100/1000 Hz, where flicker
    // dominates by orders of magnitude (printed) and the charge
    // susceptance is negligible; at 12.5 MHz the same OP-vs-core
    // relative deviation measures 8.45e-2 IDENTICALLY at KF=0
    // (control at the end of this test) and with flicker on --
    // a pre-existing charge-stamp difference, not a flicker
    // kernel effect, investigated and recorded here.
    const BSIM_BAND: f64 = 1.0e-8;
    let frequencies = [100.0, 1_000.0];
    let (circuit, period) = isolated_lo_bsim_stage();
    let noise = flicker_noise();
    let solution = circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &frequencies, noise),
            AccuracyMode::Conservative,
        )
        .unwrap();
    println!(
        "F2-BSIM: residual={:e} tail={:e} hb_res={:e} classes={:?} included={:?}",
        solution.residual_ratio,
        solution.tail_ratio,
        solution.hb_residual_ratio,
        solution.included_source_classes,
        solution.included_sources,
    );
    assert_eq!(
        solution.included_source_classes,
        vec!["resistor thermal", "BSIM4 MOSFET thermal+flicker"]
    );
    assert!(solution.residual_ratio <= 1.0);
    for (i, &f) in frequencies.iter().enumerate() {
        let op = circuit
            .noise_with_parameters("out", "VG", f, f, 1, &noise)
            .unwrap();
        let opd = op.output_density[0];
        let rel = (solution.output_density[i] - opd).abs() / opd;
        println!(
            "F2-BSIM f={f}: pnoise={:e} diag={:e} op={opd:e} rel={rel:e} cross={:e}",
            solution.output_density[i],
            solution.diagonal_density[i],
            solution.cross_term_fraction[i],
        );
        assert!(opd > 0.0);
        assert!(
            rel <= BSIM_BAND,
            "F2-BSIM f={f}: rel dev {rel:e} over band {BSIM_BAND:e}"
        );
    }
    let op_thermal = circuit
        .noise_with_parameters(
            "out",
            "VG",
            frequencies[0],
            frequencies[0],
            1,
            &thermal_noise(),
        )
        .unwrap();
    let dominance = solution.output_density[0] / op_thermal.output_density[0];
    println!(
        "F2-BSIM flicker dominance at {} Hz: flicker-on {:e} / KF=0 OP {:e} = {dominance:e}",
        frequencies[0], solution.output_density[0], op_thermal.output_density[0]
    );
    assert!(
        dominance > 100.0,
        "F2-BSIM must exercise flicker, ratio {dominance:e}"
    );
    // KF=0 control at the high frequency: the OP-vs-core
    // deviation there is the pre-existing charge-stamp
    // difference (see the band comment above), present with
    // flicker off exactly as on. Asserting it stays large pins
    // that attribution; if the OP AC matrix ever gains the
    // charge stamps this control fails and the probe set above
    // should be revisited.
    let sol0 = circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.25e7], thermal_noise()),
            AccuracyMode::Conservative,
        )
        .unwrap();
    let op0 = circuit
        .noise_with_parameters("out", "VG", 1.25e7, 1.25e7, 1, &thermal_noise())
        .unwrap();
    let rel0 = (sol0.output_density[0] - op0.output_density[0]).abs() / op0.output_density[0];
    println!(
        "F2-BSIM KF0 control f=1.25e7: pnoise={:e} op={:e} rel={rel0:e} \
         (pre-existing charge-stamp difference, flicker-independent)",
        sol0.output_density[0], op0.output_density[0]
    );
    assert!(
        rel0 > 5.0e-2,
        "F2-BSIM KF0 high-frequency control rel {rel0:e}: expected the \
         documented charge-stamp OP-vs-core difference to remain"
    );
}

#[test]
fn g2_analogue_flicker_sampling_pss_sample_doubling() {
    // G2 analogue with flicker ON (the a(t) = sqrt(s(t)) stream
    // DFT'd on the same grids): switching_stage RS = 500, H = 10,
    // PSS 132/264/528 plus the HB trajectory, exactly the G2
    // pattern and band (PAC S4 Liberal 1e-3 per doubling, changes
    // shrinking, HB vs PSS528 within band). On this fixture Id(t)
    // crosses zero every period, so a(t) = sqrt(KF|Id|/(Cox L^2))
    // has a square-root kink at cutoff and its harmonics decay
    // only algebraically -- the sampling error this gate bounds
    // is dominated by that stream together with S~/J~ at the
    // gm kink.
    let frequency = 1.3e6;
    let (circuit, period) = switching_stage(500.0);
    let options = pnoise_options_with(period, 10, "out", &[frequency], flicker_noise());
    let hb = circuit
        .periodic_noise(&options, AccuracyMode::Liberal)
        .unwrap();
    let run_pss = |steps: usize| {
        circuit
            .periodic_noise_with_trajectory(
                &options,
                PacTrajectory::Pss {
                    steps_per_period: steps,
                },
                AccuracyMode::Moderate,
            )
            .unwrap()
    };
    let p1 = run_pss(132);
    let p2 = run_pss(264);
    let p3 = run_pss(528);
    for (label, sol) in [
        ("HB", &hb),
        ("PSS132", &p1),
        ("PSS264", &p2),
        ("PSS528", &p3),
    ] {
        println!(
            "G2F {label}: samples={} full={:e} diag={:e} cross={:e} classes={:?}",
            sol.samples_per_period,
            sol.output_density[0],
            sol.diagonal_density[0],
            sol.cross_term_fraction[0],
            sol.included_source_classes,
        );
    }
    assert_eq!(
        hb.included_source_classes,
        vec!["resistor thermal", "Level-1 MOSFET thermal+flicker"]
    );
    let change1 = (p2.output_density[0] - p1.output_density[0]).abs() / p2.output_density[0];
    let change2 = (p3.output_density[0] - p2.output_density[0]).abs() / p3.output_density[0];
    let hb_change = (p3.output_density[0] - hb.output_density[0]).abs() / p3.output_density[0];
    println!(
        "G2F changes: 132->264={change1:e} 264->528={change2:e} (band 1e-3 each); \
         HB->528={hb_change:e}",
    );
    assert!(
        change1 <= 1.0e-3 && change2 <= 1.0e-3,
        "G2F PSS sample-doubling changes {change1:e}/{change2:e} over S4 band 1e-3"
    );
    assert!(
        change2 <= change1,
        "G2F sampling change must shrink under doubling: {change2:e} > {change1:e}"
    );
    assert!(
        hb_change <= 1.0e-3,
        "G2F HB(M=63) vs PSS528 change {hb_change:e} over S4 band 1e-3"
    );
}

/// Verifies the switching-diode detector reference densities against
/// recorded macOS constants within `rel <= 1e-12` (cross-platform FMA/libm
/// tolerance) and asserts exact same-process bit-identity across two runs.
fn assert_switching_detector_cross_platform_and_deterministic(
    solution: &PnoiseSolution,
    repeat: &PnoiseSolution,
    label: &str,
) {
    const REL_TOL: f64 = 1.0e-12;
    let recorded_full = 6.330208193197779e-18_f64;
    let recorded_diag = 8.858915799123063e-18_f64;
    let full_rel = (solution.output_density[0] - recorded_full).abs() / recorded_full.abs();
    let diag_rel = (solution.diagonal_density[0] - recorded_diag).abs() / recorded_diag.abs();
    println!(
        "{label}: full={:e} (recorded {recorded_full:e}, rel={full_rel:e}) \
         diag={:e} (recorded {recorded_diag:e}, rel={diag_rel:e})",
        solution.output_density[0], solution.diagonal_density[0],
    );
    assert!(
        full_rel <= REL_TOL,
        "{label} full density {:e} vs recorded {recorded_full:e} (rel={full_rel:e} > {REL_TOL:e})",
        solution.output_density[0]
    );
    assert!(
        diag_rel <= REL_TOL,
        "{label} diagonal density {:e} vs recorded {recorded_diag:e} (rel={diag_rel:e} > {REL_TOL:e})",
        solution.diagonal_density[0]
    );
    for (field, a, b) in [
        (
            "output_density",
            &solution.output_density,
            &repeat.output_density,
        ),
        (
            "diagonal_density",
            &solution.diagonal_density,
            &repeat.diagonal_density,
        ),
        (
            "cross_term_fraction",
            &solution.cross_term_fraction,
            &repeat.cross_term_fraction,
        ),
    ] {
        assert_eq!(a.len(), b.len(), "{label} {field} length");
        for (idx, (va, vb)) in a.iter().zip(b.iter()).enumerate() {
            assert_eq!(
                va.to_bits(),
                vb.to_bits(),
                "{label} {field}[{idx}] must be bit-identical across same-process runs"
            );
        }
    }
}

#[test]
fn kf0_regression_switching_detector_density_bit_identical() {
    // KF=0 regression gate: the exact G3 switching-diode detector
    // fixture/options (Liberal, H = 5, f = 1125 Hz, thermal_noise).
    let mut detector = Circuit::new();
    let input = detector.node("in");
    let output = detector.node("out");
    let ground = detector.ground();
    detector.voltage_waveform(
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
    detector.resistor("R1", input, output, 1_000.0);
    detector.diode("D1", output, ground, DiodeModel::default());
    detector.resistor("R2", output, ground, 1_000.0);
    detector.capacitor("C1", output, ground, 1.0e-7);
    let options = pnoise_options(1.0e-3, 5, "out", &[1_125.0]);
    let solution = detector
        .periodic_noise(&options, AccuracyMode::Liberal)
        .unwrap();
    let repeat = detector
        .periodic_noise(&options, AccuracyMode::Liberal)
        .unwrap();
    assert_switching_detector_cross_platform_and_deterministic(
        &solution,
        &repeat,
        "KF0 regression detector",
    );
    assert_eq!(
        solution.included_source_classes,
        vec!["resistor thermal", "diode shot+thermal"]
    );
}

#[test]
fn af_negative_rejected_with_kf_admitted_with_kf0() {
    // AF < 0 with KF > 0: named PNoise rejection (singular
    // |Id|^AF at Id = 0 crossings). AF < 0 with KF = 0: admitted,
    // exact legacy flicker-off behaviour (flicker_density returns
    // 0.0 before any powf), legacy thermal class strings.
    let (circuit, period) = mosfet_stage(0.05);
    let mut bad = flicker_noise();
    bad.flicker_af = -1.0;
    let error = circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], bad),
            AccuracyMode::Moderate,
        )
        .expect_err("AF<0 with KF>0 must be refused by name");
    let message = error.to_string();
    println!("AF<0+KF>0 rejection: {message}");
    assert!(
        message.contains("PNoise flicker AF is negative"),
        "{message}"
    );
    assert!(message.contains("KF*|Id|^AF"), "{message}");

    let mut off = thermal_noise();
    off.flicker_af = -1.0;
    let solution = circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], off),
            AccuracyMode::Moderate,
        )
        .unwrap();
    println!(
        "AF<0+KF=0 admitted: full={:e} diag={:e} classes={:?}",
        solution.output_density[0], solution.diagonal_density[0], solution.included_source_classes,
    );
    assert!(solution.output_density[0] > 0.0 && solution.output_density[0].is_finite());
    assert_eq!(
        solution.included_source_classes,
        vec!["resistor thermal", "Level-1 MOSFET thermal"]
    );
}

/// Switching diode detector (the G3/KF0 fixture shape): `V1`
/// sine (offset 1 V, amplitude 0.3 V, 1 kHz) -> `R1` -> `out`,
/// `D1` to ground, `R2` to ground, `C1` to ground; optionally a
/// zero-valued current probe `IPROBE` at `out` (no branch
/// unknown, no trajectory effect at value 0).
fn diode_detector_stage(with_iprobe: bool) -> (Circuit, f64) {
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
    if with_iprobe {
        circuit.current_source("IPROBE", output, ground, 0.0);
    }
    (circuit, 1.0e-3)
}

#[test]
fn ir_g1b_lti_isolated_lo_referred_matches_op_input_referred() {
    // IR-G1b (LTI exact, referred): resistor+MOSFET DC-biased
    // fixture with the LO on an isolated branch (the F2
    // fixture), so Id/gm/intensities are constant along the
    // trajectory and the κ=0 referred density must reproduce
    // the OP `Circuit::noise` input_referred, flicker-inclusive
    // on both sides (explicit KF, explicit global Cox). Band
    // decomposition, printed per frequency: density rel <= 5e-9
    // (the GMIN-derived G1b band: 1e-12 S shunt against ~1e-3 S
    // branches perturbs a transfer ~1e-9 relative, a density
    // ~2e-9, band 5e-9) and gain^2 rel <= 1e-8 (2x the S1 gain
    // band of 5e-9 for the transfer itself), so the referred
    // total (density / gain^2) is asserted at <= 2e-8.
    const DENSITY_BAND: f64 = 5.0e-9;
    const GAIN2_BAND: f64 = 1.0e-8;
    const TOTAL_BAND: f64 = 2.0e-8;
    let frequencies = [2_000.0, 17_000.0, 1.3e6];
    let (circuit, period) = isolated_lo_level1_stage();
    let mut noise = flicker_noise();
    noise.oxide_capacitance = 0.008;
    let solution = circuit
        .periodic_noise(
            &pnoise_options_referred(period, 5, "out", &frequencies, noise, "VG", 0),
            AccuracyMode::Conservative,
        )
        .unwrap();
    println!(
        "IR-G1b: residual={:e} tail={:e} hb_res={:e} classes={:?} probe={:?} κ={} \
         fin={:?}",
        solution.residual_ratio,
        solution.tail_ratio,
        solution.hb_residual_ratio,
        solution.included_source_classes,
        solution.input_source,
        solution.conversion_sideband,
        solution.input_frequencies,
    );
    assert_eq!(solution.input_source, Some("VG".to_string()));
    assert_eq!(solution.conversion_sideband, 0);
    assert_eq!(solution.input_frequencies, Some(frequencies.to_vec()));
    assert_eq!(
        solution.integrated_input_variance,
        solution.integrate_input_referred()
    );
    let referred = solution
        .input_referred
        .as_ref()
        .expect("referral on must carry input_referred");
    assert!(solution.residual_ratio <= 1.0);
    for (i, &f) in frequencies.iter().enumerate() {
        let op = circuit
            .noise_with_parameters("out", "VG", f, f, 1, &noise)
            .unwrap();
        let density_rel =
            (solution.output_density[i] - op.output_density[0]).abs() / op.output_density[0];
        let gain2_pnoise = solution.output_density[i] / referred[i];
        let gain2_op = op.output_density[0] / op.input_referred[0];
        let gain2_rel = (gain2_pnoise - gain2_op).abs() / gain2_op;
        let total_rel = (referred[i] - op.input_referred[0]).abs() / op.input_referred[0];
        println!(
            "IR-G1b f={f}: pnoise_out={:e} op_out={:e} density_rel={density_rel:e} (band \
             {DENSITY_BAND:e}); referred={:e} op_referred={:e} total_rel={total_rel:e} (band \
             {TOTAL_BAND:e}); gain2_pnoise={gain2_pnoise:e} gain2_op={gain2_op:e} \
             gain2_rel={gain2_rel:e} (band {GAIN2_BAND:e})",
            solution.output_density[i], op.output_density[0], referred[i], op.input_referred[0],
        );
        assert!(op.output_density[0] > 0.0 && op.input_referred[0] > 0.0);
        assert!(
            density_rel <= DENSITY_BAND,
            "IR-G1b f={f}: density component {density_rel:e} over {DENSITY_BAND:e}"
        );
        assert!(
            gain2_rel <= GAIN2_BAND,
            "IR-G1b f={f}: gain^2 component {gain2_rel:e} over {GAIN2_BAND:e}"
        );
        assert!(
            total_rel <= TOTAL_BAND,
            "IR-G1b f={f}: referred total {total_rel:e} over derived band {TOTAL_BAND:e}"
        );
    }
}

#[test]
fn ir_g1a_zero_lo_referred_approaches_op_quadratically() {
    // IR-G1a: the G1a zero-LO ladder with the κ=0 referred
    // density (probe VIN) against the OP input_referred on the
    // same thermal slice. Both the density and the gain are
    // even in eps, so the referred deviation also expands as
    // O(eps^2): shrink ~4x per halving asserted in [2, 8] and
    // cumulative >= 32 over the three halvings, exactly as G1a.
    let frequency = 1.3e6;
    let amplitudes = [0.08, 0.04, 0.02, 0.01];
    let mut deviations: Vec<f64> = Vec::new();
    for &eps in &amplitudes {
        let (circuit, period) = mosfet_stage(eps);
        let solution = circuit
            .periodic_noise(
                &pnoise_options_referred(period, 5, "out", &[frequency], thermal_noise(), "VIN", 0),
                AccuracyMode::Moderate,
            )
            .unwrap();
        let op = circuit
            .noise_with_parameters("out", "VIN", frequency, frequency, 1, &thermal_noise())
            .unwrap();
        let referred = solution.input_referred.as_ref().unwrap()[0];
        let deviation = (referred - op.input_referred[0]) / op.input_referred[0];
        deviations.push(deviation);
        println!(
            "IR-G1a eps={eps:e}: pnoise_out={:e} referred={referred:e} op_out={:e} \
             op_referred={:e} rel_dev={deviation:e} gain2_pnoise={:e} gain2_op={:e} \
             residual={:e}",
            solution.output_density[0],
            op.output_density[0],
            op.input_referred[0],
            solution.output_density[0] / referred,
            op.output_density[0] / op.input_referred[0],
            solution.residual_ratio,
        );
        assert!(solution.residual_ratio <= 1.0);
        assert!(op.input_referred[0] > 0.0 && referred > 0.0);
    }
    for pair in deviations.windows(2) {
        let ratio = pair[0].abs() / pair[1].abs();
        println!(
            "IR-G1a shrink ratio: {:e} -> {:e} = {ratio:e} (quadratic theory 4)",
            pair[0].abs(),
            pair[1].abs()
        );
        assert!(
            (2.0..=8.0).contains(&ratio),
            "IR-G1a referred shrink ratio {ratio:e} outside [2, 8]"
        );
    }
    let cumulative = deviations[0].abs() / deviations[3].abs();
    println!(
        "IR-G1a cumulative shrink eps=0.08 -> 0.01: {cumulative:e} (quadratic theory 64); \
         smallest-eps deviation={:e}",
        deviations[3].abs()
    );
    assert!(cumulative >= 32.0, "IR-G1a cumulative {cumulative:e} < 32");
}

#[test]
fn ir_f1_flicker_zero_lo_referred_approaches_op_quadratically() {
    // IR-F1: the F1 zero-LO flicker ladder (same saturation
    // stage, flicker ON with explicit KF/AF on both sides) with
    // the κ=0 referred density (probe VIN) against the OP
    // flicker-inclusive input_referred. The POST flicker term
    // dominates this fixture (F1: ~50x over thermal at the
    // probe), so the quadratic shrink exercised here is the
    // flicker kernel's, as in F1 -- asserted in [2, 8] per
    // halving and cumulative >= 32, as in IR-G1a.
    let frequency = 1.3e6;
    let amplitudes = [0.08, 0.04, 0.02, 0.01];
    let mut deviations: Vec<f64> = Vec::new();
    for &eps in &amplitudes {
        let (circuit, period) = mosfet_stage(eps);
        let noise = flicker_noise();
        let solution = circuit
            .periodic_noise(
                &pnoise_options_referred(period, 5, "out", &[frequency], noise, "VIN", 0),
                AccuracyMode::Moderate,
            )
            .unwrap();
        let op = circuit
            .noise_with_parameters("out", "VIN", frequency, frequency, 1, &noise)
            .unwrap();
        let referred = solution.input_referred.as_ref().unwrap()[0];
        let deviation = (referred - op.input_referred[0]) / op.input_referred[0];
        deviations.push(deviation);
        println!(
            "IR-F1 eps={eps:e}: pnoise_out={:e} referred={referred:e} op_out={:e} \
             op_referred={:e} rel_dev={deviation:e} classes={:?} residual={:e}",
            solution.output_density[0],
            op.output_density[0],
            op.input_referred[0],
            solution.included_source_classes,
            solution.residual_ratio,
        );
        assert!(solution.residual_ratio <= 1.0);
        assert!(op.input_referred[0] > 0.0 && referred > 0.0);
        assert_eq!(
            solution.included_source_classes,
            vec!["resistor thermal", "Level-1 MOSFET thermal+flicker"]
        );
    }
    for pair in deviations.windows(2) {
        let ratio = pair[0].abs() / pair[1].abs();
        println!(
            "IR-F1 shrink ratio: {:e} -> {:e} = {ratio:e} (quadratic theory 4)",
            pair[0].abs(),
            pair[1].abs()
        );
        assert!(
            (2.0..=8.0).contains(&ratio),
            "IR-F1 referred shrink ratio {ratio:e} outside [2, 8]"
        );
    }
    let cumulative = deviations[0].abs() / deviations[3].abs();
    println!(
        "IR-F1 cumulative shrink eps=0.08 -> 0.01: {cumulative:e} (quadratic theory 64); \
         smallest-eps deviation={:e}",
        deviations[3].abs()
    );
    assert!(cumulative >= 32.0, "IR-F1 cumulative {cumulative:e} < 32");
}

#[test]
fn ir_f2_flicker_isolated_lo_referred_matches_op() {
    // IR-F2 (mirror of F2's structure, referred): isolated-LO
    // fixtures collapse Id/gm/a(t) to constants, so the κ=0
    // referred density (probe VG) must equal the OP
    // flicker-inclusive input_referred. Level-1 band: the
    // IR-G1b derived total 2e-8 (density 5e-9 + gain^2 1e-8),
    // Conservative, explicit global Cox 0.008 both sides, with
    // the F2 flicker-dominance print (>100 at the lowest probe
    // against the KF=0 OP density).
    const TOTAL_BAND: f64 = 2.0e-8;
    let frequencies = [2_000.0, 17_000.0, 1.3e6];
    let (circuit, period) = isolated_lo_level1_stage();
    let mut noise = flicker_noise();
    noise.oxide_capacitance = 0.008;
    let solution = circuit
        .periodic_noise(
            &pnoise_options_referred(period, 5, "out", &frequencies, noise, "VG", 0),
            AccuracyMode::Conservative,
        )
        .unwrap();
    let referred = solution.input_referred.as_ref().unwrap();
    println!(
        "IR-F2-L1: residual={:e} classes={:?}",
        solution.residual_ratio, solution.included_source_classes
    );
    assert_eq!(
        solution.included_source_classes,
        vec!["resistor thermal", "Level-1 MOSFET thermal+flicker"]
    );
    for (i, &f) in frequencies.iter().enumerate() {
        let op = circuit
            .noise_with_parameters("out", "VG", f, f, 1, &noise)
            .unwrap();
        let total_rel = (referred[i] - op.input_referred[0]).abs() / op.input_referred[0];
        println!(
            "IR-F2-L1 f={f}: pnoise_out={:e} op_out={:e} referred={:e} \
             op_referred={:e} total_rel={total_rel:e} (band {TOTAL_BAND:e})",
            solution.output_density[i], op.output_density[0], referred[i], op.input_referred[0],
        );
        assert!(op.input_referred[0] > 0.0);
        assert!(
            total_rel <= TOTAL_BAND,
            "IR-F2-L1 f={f}: referred rel {total_rel:e} over band {TOTAL_BAND:e}"
        );
    }
    let op_thermal = circuit
        .noise_with_parameters(
            "out",
            "VG",
            frequencies[0],
            frequencies[0],
            1,
            &thermal_noise(),
        )
        .unwrap();
    let dominance = solution.output_density[0] / op_thermal.output_density[0];
    println!(
        "IR-F2-L1 flicker dominance at {} Hz: {:e} / KF=0 OP {:e} = {dominance:e}",
        frequencies[0], solution.output_density[0], op_thermal.output_density[0]
    );
    assert!(dominance > 100.0, "IR-F2-L1 dominance {dominance:e}");

    // BSIM4 variant (card Cox): band 1e-8 as documented for F2
    // (the GMIN 5e-9 widened 2x for the BSIM intrinsic-charge
    // displacement stamped in the HB/PAC block matrix but absent
    // from the conductive-only OP AC matrix, plus the OP
    // Moderate operating-point tolerance), asserted on both the
    // density component and the referred total at 100/1000 Hz,
    // where flicker dominates and the charge susceptance is
    // negligible.
    const BSIM_BAND: f64 = 1.0e-8;
    let frequencies = [100.0, 1_000.0];
    let (circuit, period) = isolated_lo_bsim_stage();
    let noise = flicker_noise();
    let solution = circuit
        .periodic_noise(
            &pnoise_options_referred(period, 5, "out", &frequencies, noise, "VG", 0),
            AccuracyMode::Conservative,
        )
        .unwrap();
    let referred = solution.input_referred.as_ref().unwrap();
    println!(
        "IR-F2-BSIM: residual={:e} classes={:?}",
        solution.residual_ratio, solution.included_source_classes
    );
    assert_eq!(
        solution.included_source_classes,
        vec!["resistor thermal", "BSIM4 MOSFET thermal+flicker"]
    );
    for (i, &f) in frequencies.iter().enumerate() {
        let op = circuit
            .noise_with_parameters("out", "VG", f, f, 1, &noise)
            .unwrap();
        let density_rel =
            (solution.output_density[i] - op.output_density[0]).abs() / op.output_density[0];
        let total_rel = (referred[i] - op.input_referred[0]).abs() / op.input_referred[0];
        println!(
            "IR-F2-BSIM f={f}: pnoise_out={:e} op_out={:e} density_rel={density_rel:e} \
             referred={:e} op_referred={:e} total_rel={total_rel:e} (band {BSIM_BAND:e})",
            solution.output_density[i], op.output_density[0], referred[i], op.input_referred[0],
        );
        assert!(op.output_density[0] > 0.0 && op.input_referred[0] > 0.0);
        assert!(
            density_rel <= BSIM_BAND,
            "IR-F2-BSIM f={f}: density rel {density_rel:e} over {BSIM_BAND:e}"
        );
        assert!(
            total_rel <= BSIM_BAND,
            "IR-F2-BSIM f={f}: referred total {total_rel:e} over {BSIM_BAND:e}"
        );
    }
    let op_thermal = circuit
        .noise_with_parameters(
            "out",
            "VG",
            frequencies[0],
            frequencies[0],
            1,
            &thermal_noise(),
        )
        .unwrap();
    let dominance = solution.output_density[0] / op_thermal.output_density[0];
    println!(
        "IR-F2-BSIM flicker dominance at {} Hz: {:e} / KF=0 OP {:e} = {dominance:e}",
        frequencies[0], solution.output_density[0], op_thermal.output_density[0]
    );
    assert!(dominance > 100.0, "IR-F2-BSIM dominance {dominance:e}");

    // KF=0 control at 12.5 MHz (mirror of F2): the OP-vs-core
    // deviation there is the pre-existing charge-stamp
    // difference (BSIM charge susceptance in the block matrix,
    // absent from the OP AC matrix), present with flicker off
    // exactly as on -- asserting it stays large, on both the
    // density and the referred total, pins that attribution:
    // the growing high-frequency deviation is the charge stamp,
    // not the flicker kernel or the referral quotient.
    let sol0 = circuit
        .periodic_noise(
            &pnoise_options_referred(period, 5, "out", &[1.25e7], thermal_noise(), "VG", 0),
            AccuracyMode::Conservative,
        )
        .unwrap();
    let op0 = circuit
        .noise_with_parameters("out", "VG", 1.25e7, 1.25e7, 1, &thermal_noise())
        .unwrap();
    let density_rel0 =
        (sol0.output_density[0] - op0.output_density[0]).abs() / op0.output_density[0];
    let referred0 = sol0.input_referred.as_ref().unwrap()[0];
    let referred_rel0 = (referred0 - op0.input_referred[0]).abs() / op0.input_referred[0];
    println!(
        "IR-F2-BSIM KF0 control f=1.25e7: pnoise={:e} op={:e} density_rel={density_rel0:e}; \
         referred={referred0:e} op_referred={:e} referred_rel={referred_rel0:e} \
         (pre-existing charge-stamp difference, flicker-independent)",
        sol0.output_density[0], op0.output_density[0], op0.input_referred[0],
    );
    assert!(
        density_rel0 > 5.0e-2,
        "IR-F2-BSIM KF0 density control rel {density_rel0:e}: expected the \
         documented charge-stamp OP-vs-core difference to remain"
    );
    assert!(
        referred_rel0 > 5.0e-2,
        "IR-F2-BSIM KF0 referred control rel {referred_rel0:e}: expected the \
         documented charge-stamp OP-vs-core difference to remain"
    );
}

#[test]
fn ir_g3_mixer_algebra_tautology_check_and_discrimination() {
    // IR-G3 (honestly labelled tautology check): on the diode
    // detector with a current probe IPROBE at `out`, the κ=-1
    // referred density at f_out must equal the PUBLIC
    // periodic_noise S_out(f_out) divided by |public
    // periodic_pxf G_-1(f_in)|^2 -- the same forward machinery
    // recomputed through the public PXF API, so this pins the
    // pair bookkeeping (f_in derivation, sideband read, output
    // node, full-only quotient, derived-axis integral), not an
    // independent physics reference. Band 1e-9 relative: both
    // sides solve the identical block systems deterministically,
    // so agreement is at LU-rounding level. Discrimination:
    // referred(-1)/referred(0) >= 5 at 125 Hz (the feasibility
    // probe measured ~22x; printed below).
    let (circuit, period) = diode_detector_stage(true);
    let frequencies = [125.0, 375.0];
    let derived = [1_125.0, 1_375.0];
    let solution = circuit
        .periodic_noise(
            &pnoise_options_referred(
                period,
                5,
                "out",
                &frequencies,
                thermal_noise(),
                "IPROBE",
                -1,
            ),
            AccuracyMode::Liberal,
        )
        .unwrap();
    let public_off = circuit
        .periodic_noise(
            &pnoise_options(period, 5, "out", &frequencies),
            AccuracyMode::Liberal,
        )
        .unwrap();
    let pxf = circuit
        .periodic_pxf(
            &PxfOptions {
                period,
                harmonics: 5,
                input_sources: vec!["IPROBE".to_string()],
                input_frequencies: derived.to_vec(),
            },
            AccuracyMode::Liberal,
        )
        .unwrap();
    let referred = solution.input_referred.as_ref().unwrap().clone();
    assert_eq!(solution.input_frequencies, Some(derived.to_vec()));
    assert_eq!(solution.input_source, Some("IPROBE".to_string()));
    println!(
        "IR-G3: residual={:e} pxf_residual={:e} off==on output_density={} \
         integrated_field={:?} method={:?}",
        solution.residual_ratio,
        pxf.residual_ratio,
        public_off.output_density == solution.output_density,
        solution.integrated_input_variance,
        solution.integrate_input_referred(),
    );
    assert!(solution.residual_ratio <= 1.0 && pxf.residual_ratio <= 1.0);
    assert_eq!(
        public_off.output_density, solution.output_density,
        "referral on must not perturb the output densities at all"
    );
    let mut expected_referred: Vec<f64> = Vec::new();
    for (i, &f_out) in frequencies.iter().enumerate() {
        let gain = pxf.value_at(0, i, -1, "out").unwrap();
        let expected = public_off.output_density[i] / gain.abs_squared();
        expected_referred.push(expected);
        let rel = (referred[i] - expected).abs() / expected;
        println!(
            "IR-G3 f_out={f_out} f_in={}: public_Sout={:e} core_Sout={:e} G_-1={gain:?} \
             |G|^2={:e} expected_referred={expected:e} referred={:e} rel={rel:e} (band 1e-9)",
            derived[i],
            public_off.output_density[i],
            solution.output_density[i],
            gain.abs_squared(),
            referred[i],
        );
        assert!(gain.abs_squared() > 0.0);
        assert!(
            rel <= 1.0e-9,
            "IR-G3 f_out={f_out}: referred rel {rel:e} over 1e-9"
        );
    }
    // Integrated check on the derived axis (two points: the
    // single log-trapezoid interval, recomputed here from the
    // public-API expected referred values).
    let expected_integral = 0.5
        * (expected_referred[0] * derived[0] + expected_referred[1] * derived[1])
        * (derived[1] / derived[0]).ln();
    let integrated = solution.integrate_input_referred().unwrap();
    let rel_integral = (integrated - expected_integral).abs() / expected_integral;
    println!(
        "IR-G3 integrated: method={integrated:e} field={:?} expected={expected_integral:e} \
         rel={rel_integral:e} (band 1e-9)",
        solution.integrated_input_variance
    );
    assert_eq!(
        solution.integrated_input_variance,
        solution.integrate_input_referred()
    );
    assert!(
        rel_integral <= 1.0e-9,
        "IR-G3 integrated rel {rel_integral:e} over 1e-9"
    );
    // Discrimination against κ=0 at the same output frequency.
    let solution0 = circuit
        .periodic_noise(
            &pnoise_options_referred(period, 5, "out", &[125.0], thermal_noise(), "IPROBE", 0),
            AccuracyMode::Liberal,
        )
        .unwrap();
    let referred0 = solution0.input_referred.as_ref().unwrap()[0];
    let ratio = referred[0] / referred0;
    println!(
        "IR-G3 discrimination at f_out=125 Hz: referred(-1)={:e} (f_in=1125) \
         referred(0)={referred0:e} (f_in=125) ratio={ratio:e} (assert >= 5)",
        referred[0]
    );
    assert!(
        ratio >= 5.0,
        "IR-G3 referred(-1)/referred(0) discrimination {ratio:e} below 5"
    );
}

#[test]
fn ir_z_ground_output_zero_gain_named_error() {
    // IR-Z: ground output ("0") has no unknown, so the forward
    // gain is structurally zero; referral on must refuse by
    // name (probe, f_in, f_out, κ, output) and never panic on
    // a ground-index read.
    let (circuit, period) = mosfet_stage(0.3);
    let error = circuit
        .periodic_noise(
            &pnoise_options_referred(period, 5, "0", &[1.3e6], thermal_noise(), "VIN", 0),
            AccuracyMode::Moderate,
        )
        .expect_err("ground output with referral on must be a named zero-gain error");
    let message = error.to_string();
    println!("IR-Z ground zero-gain rejection: {message}");
    assert!(message.contains("zero gain"), "{message}");
    assert!(message.contains("'VIN'"), "{message}");
    assert!(message.contains("f_in = 1.3e6"), "{message}");
    assert!(message.contains("f_out = 1.3e6"), "{message}");
    assert!(message.contains("κ = 0"), "{message}");
    assert!(message.contains("'0'"), "{message}");

    // Probe existence is resolved by reusing `driven_rhs`
    // (no separate pre-check): an unknown probe propagates
    // its named unknown-source error before any trajectory work.
    let error = circuit
        .periodic_noise(
            &pnoise_options_referred(period, 5, "out", &[1.3e6], thermal_noise(), "NOPE", 0),
            AccuracyMode::Moderate,
        )
        .expect_err("unknown referral probe must be refused by name");
    let message = error.to_string();
    println!("IR-Z unknown-probe rejection: {message}");
    assert!(
        message.contains("unknown independent source 'NOPE'"),
        "{message}"
    );
}

#[test]
fn ir_legacy_referral_none_bit_identical_and_fields_none() {
    // IR-legacy: referral None matches the recorded macOS densities within
    // `rel <= 1e-12` across platforms, is bit-identical across same-process
    // repeats, and every referral solution field is None/0.
    let (detector, period) = diode_detector_stage(false);
    let options = pnoise_options(period, 5, "out", &[1_125.0]);
    let solution = detector
        .periodic_noise(&options, AccuracyMode::Liberal)
        .unwrap();
    let repeat = detector
        .periodic_noise(&options, AccuracyMode::Liberal)
        .unwrap();
    assert_switching_detector_cross_platform_and_deterministic(&solution, &repeat, "IR-legacy");
    assert_eq!(solution.input_source, None);
    assert_eq!(solution.conversion_sideband, 0);
    assert_eq!(solution.input_frequencies, None);
    assert_eq!(solution.input_referred, None);
    assert_eq!(solution.integrated_input_variance, None);
    assert_eq!(solution.integrate_input_referred(), None);
}

// ---------------------------------------------------------------------
// Per-device flicker card overrides (PNoise half of gates 1/2/4/6/8).
// ---------------------------------------------------------------------

#[test]
fn flicker_card_none_vs_some_global_bit_identical_pnoise() {
    // Gate 1 (PNoise half): Some(global KF), Some(global AF) on M1
    // reproduces the no-card densities bit-for-bit (full and
    // diagonal), because the resolver substitutes identical values
    // into the same flicker_density arithmetic.
    let (reference_circuit, period) = mosfet_stage(0.05);
    let noise = flicker_noise();
    let reference = reference_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], noise),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let (card_circuit, _) =
        mosfet_stage_with_flicker(0.05, Some(noise.flicker_kf), Some(noise.flicker_af));
    let card = card_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], noise),
            AccuracyMode::Moderate,
        )
        .unwrap();
    println!(
        "PNoise card-vs-global bit-identical: full={} diag={} classes={:?} (reference full={:e})",
        reference.output_density == card.output_density,
        reference.diagonal_density == card.diagonal_density,
        card.included_source_classes,
        reference.output_density[0]
    );
    assert_eq!(card.output_density, reference.output_density);
    assert_eq!(card.diagonal_density, reference.diagonal_density);
    assert_eq!(
        card.included_source_classes,
        reference.included_source_classes
    );
}

#[test]
fn flicker_card_kf0_pin_bit_identical_pnoise() {
    // Gate 2 (PNoise half, mirroring the KF=0 pin pattern of
    // `kf0_regression_switching_detector_density_bit_identical`):
    // card KF = Some(0.0) under a global KF > 0 is bit-identical to
    // the global-KF=0 thermal-only run, full and diagonal, and the
    // class metadata reads thermal (no effective-active device).
    let (pinned_circuit, period) = mosfet_stage_with_flicker(0.05, Some(0.0), None);
    let pinned = pinned_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], flicker_noise()),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let (thermal_circuit, _) = mosfet_stage(0.05);
    let thermal = thermal_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], thermal_noise()),
            AccuracyMode::Moderate,
        )
        .unwrap();
    println!(
        "PNoise KF0 pin bit-identical: full={} diag={} full={:e} thermal={:e} classes={:?}",
        pinned.output_density == thermal.output_density,
        pinned.diagonal_density == thermal.diagonal_density,
        pinned.output_density[0],
        thermal.output_density[0],
        pinned.included_source_classes
    );
    assert_eq!(pinned.output_density, thermal.output_density);
    assert_eq!(pinned.diagonal_density, thermal.diagonal_density);
    assert_eq!(
        pinned.included_source_classes,
        vec!["resistor thermal", "Level-1 MOSFET thermal"]
    );
}

#[test]
fn flicker_card_kf4_scales_post_density_pnoise() {
    // Gate 4: F1-style saturation fixture (eps = 0.05, H = 5,
    // f = 1.3 MHz, Moderate). The POST flicker density is
    // homogeneous of degree one in KF (s(t) scales with KF,
    // a(t) = sqrt(s(t)) with sqrt(KF), the kernel is quadratic in
    // a(t)), and the trajectory/transfers/white terms are
    // flicker-independent, so with the card at 4x the global KF:
    //   full_card - full_KF0 == 4 * (full_global - full_KF0)
    // within the F1/GMIN-derived band (5e-9, see G1b/F1).
    // Dominance sanity: the flicker part at the probe dwarfs the
    // KF0 density (printed; asserted > 10x).
    const GMIN_BAND: f64 = 5.0e-9;
    let frequency = 1.3e6;
    let noise = flicker_noise();
    let (thermal_circuit, period) = mosfet_stage(0.05);
    let full_kf0 = thermal_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[frequency], thermal_noise()),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let full_global = thermal_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[frequency], noise),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let (card_circuit, _) = mosfet_stage_with_flicker(0.05, Some(4.0 * noise.flicker_kf), None);
    let full_card = card_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[frequency], noise),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let flicker_global = full_global.output_density[0] - full_kf0.output_density[0];
    let flicker_card = full_card.output_density[0] - full_kf0.output_density[0];
    let expected = 4.0 * flicker_global;
    let rel = (flicker_card - expected).abs() / expected;
    let dominance = flicker_global / full_kf0.output_density[0];
    println!(
        "PNoise KF4x: KF0={:e} global={:e} card4x={:e} flicker_global={flicker_global:e} \
         flicker_card={flicker_card:e} expected4x={expected:e} rel_dev={rel:e} \
         dominance_over_KF0={dominance:e} classes_card={:?}",
        full_kf0.output_density[0],
        full_global.output_density[0],
        full_card.output_density[0],
        full_card.included_source_classes
    );
    assert!(flicker_global > 0.0 && flicker_card > 0.0);
    assert!(
        dominance > 10.0,
        "fixture must be flicker-dominated, ratio {dominance:e}"
    );
    assert!(
        rel <= GMIN_BAND,
        "KF4x flicker scaling rel dev {rel:e} over F1 band {GMIN_BAND:e}"
    );
    let flicker_global_diag = full_global.diagonal_density[0] - full_kf0.diagonal_density[0];
    let flicker_card_diag = full_card.diagonal_density[0] - full_kf0.diagonal_density[0];
    let rel_diag =
        (flicker_card_diag - 4.0 * flicker_global_diag).abs() / (4.0 * flicker_global_diag);
    println!(
        "PNoise KF4x diagonal: rel_dev={rel_diag:e} (flicker_diag_global={flicker_global_diag:e})"
    );
    assert!(rel_diag <= GMIN_BAND, "diagonal KF4x rel dev {rel_diag:e}");
}

#[test]
fn flicker_card_guards_pnoise_named_and_global_byte_identical() {
    // Gate 6 (PNoise half): card AF < 0 with effective KF > 0 is
    // refused by name at trajectory entry (device + effective
    // values); card KF = Some(0.0) admits a negative card AF
    // (effective KF = 0, bit-identical to thermal-only); a
    // global-only circuit keeps the legacy global refusal
    // byte-identically.
    let (circuit, period) = mosfet_stage_with_flicker(0.05, None, Some(-1.0));
    let error = circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], flicker_noise()),
            AccuracyMode::Moderate,
        )
        .expect_err("card AF<0 with effective KF>0 must be refused by name");
    let message = error.to_string();
    println!("PNoise card-AF guard: {message}");
    assert!(
        message.contains("PNoise flicker AF is negative (-1) for device 'M1'"),
        "{message}"
    );
    assert!(
        message.contains("effective KF > 0 (0.0000000000000000000000001)"),
        "{message}"
    );
    // Card KF > 0 under a global KF = 0 with negative global AF.
    let mut resurrect_bad = thermal_noise();
    resurrect_bad.flicker_af = -1.0;
    let (circuit, _) = mosfet_stage_with_flicker(0.05, Some(1.0e-25), None);
    let error = circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], resurrect_bad),
            AccuracyMode::Moderate,
        )
        .expect_err("card KF>0 with effective AF<0 must be refused by name");
    let message = error.to_string();
    println!("PNoise card-KF guard: {message}");
    assert!(
        message.contains("PNoise flicker AF is negative (-1) for device 'M1'"),
        "{message}"
    );
    // Card KF = Some(0.0) with card AF < 0: admitted, thermal-only.
    let (circuit, _) = mosfet_stage_with_flicker(0.05, Some(0.0), Some(-1.0));
    let admitted = circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], flicker_noise()),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let (thermal_circuit, _) = mosfet_stage(0.05);
    let thermal = thermal_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], thermal_noise()),
            AccuracyMode::Moderate,
        )
        .unwrap();
    println!(
        "PNoise card-KF0/AF<0 admitted bit-identical to thermal: full={} diag={}",
        admitted.output_density == thermal.output_density,
        admitted.diagonal_density == thermal.diagonal_density
    );
    assert_eq!(admitted.output_density, thermal.output_density);
    assert_eq!(admitted.diagonal_density, thermal.diagonal_density);
    // Global-only circuit: legacy refusal byte-identical.
    let mut bad = flicker_noise();
    bad.flicker_af = -1.0;
    let (circuit, _) = mosfet_stage(0.05);
    let error = circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[1.3e6], bad),
            AccuracyMode::Moderate,
        )
        .expect_err("global AF<0 with KF>0 must keep the legacy refusal");
    let message = error.to_string();
    println!("PNoise global guard: {message}");
    assert_eq!(
        message,
        "PNoise flicker AF is negative (-1) with KF > 0 \
         (0.0000000000000000000000001): the POST flicker numerator \
         KF*|Id|^AF is singular at Id = 0 crossings on a periodic \
         trajectory; refusing AF < 0 with KF > 0 in PNoise (set KF \
         = 0 for the flicker-off legacy behaviour, or use AF >= 0)"
    );
}

#[test]
fn flicker_card_resurrection_under_global_kf0_pnoise() {
    // Gate 8 (PNoise half): global KF = 0 with a card KF > 0 shows
    // flicker present -- density above the thermal-only run,
    // bit-identical to carrying the same KF globally with a None
    // card, and the class metadata reads thermal+flicker (the
    // any-effective-KF circuit scan, not the global alone).
    let frequency = 1.3e6;
    let (thermal_circuit, period) = mosfet_stage(0.05);
    let thermal = thermal_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[frequency], thermal_noise()),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let global_carried = thermal_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[frequency], flicker_noise()),
            AccuracyMode::Moderate,
        )
        .unwrap();
    let (card_circuit, _) = mosfet_stage_with_flicker(0.05, Some(1.0e-25), None);
    let resurrected = card_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &[frequency], thermal_noise()),
            AccuracyMode::Moderate,
        )
        .unwrap();
    println!(
        "PNoise resurrection: thermal={:e} global={:e} card_under_KF0={:e} \
         bit-identical-to-global={} classes={:?}",
        thermal.output_density[0],
        global_carried.output_density[0],
        resurrected.output_density[0],
        resurrected.output_density == global_carried.output_density,
        resurrected.included_source_classes
    );
    assert!(resurrected.output_density[0] > thermal.output_density[0]);
    assert_eq!(resurrected.output_density, global_carried.output_density);
    assert_eq!(
        resurrected.diagonal_density,
        global_carried.diagonal_density
    );
    assert_eq!(
        resurrected.included_source_classes,
        vec!["resistor thermal", "Level-1 MOSFET thermal+flicker"]
    );
}

#[test]
fn bsim4_flicker_card_legacy_and_resurrection_pnoise() {
    // The BSIM4 intensity arm substitutes through the same
    // resolver in the periodic seam: Some(global) is
    // bit-identical to None, and a card KF > 0 under a global
    // KF = 0 resurrects the BSIM flicker class and density
    // (isolated-LO fixture, flicker-dominated probe).
    let frequencies = [1_000.0];
    let (reference_circuit, period) = isolated_lo_bsim_stage();
    let reference = reference_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &frequencies, flicker_noise()),
            AccuracyMode::Conservative,
        )
        .unwrap();
    let (card_circuit, _) = isolated_lo_bsim_stage_with_flicker(Some(1.0e-25), Some(1.0));
    let card = card_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &frequencies, flicker_noise()),
            AccuracyMode::Conservative,
        )
        .unwrap();
    println!(
        "BSIM4 PNoise legacy bit-identical: full={} diag={} full={:e} classes={:?}",
        reference.output_density == card.output_density,
        reference.diagonal_density == card.diagonal_density,
        reference.output_density[0],
        card.included_source_classes
    );
    assert_eq!(card.output_density, reference.output_density);
    assert_eq!(card.diagonal_density, reference.diagonal_density);
    let (resurrect_circuit, _) = isolated_lo_bsim_stage_with_flicker(Some(1.0e-25), None);
    let resurrected = resurrect_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &frequencies, thermal_noise()),
            AccuracyMode::Conservative,
        )
        .unwrap();
    let thermal = reference_circuit
        .periodic_noise(
            &pnoise_options_with(period, 5, "out", &frequencies, thermal_noise()),
            AccuracyMode::Conservative,
        )
        .unwrap();
    println!(
        "BSIM4 PNoise resurrection: thermal={:e} resurrected={:e} \
         bit-identical-to-global={} classes={:?}",
        thermal.output_density[0],
        resurrected.output_density[0],
        resurrected.output_density == reference.output_density,
        resurrected.included_source_classes
    );
    assert!(resurrected.output_density[0] > thermal.output_density[0]);
    assert_eq!(resurrected.output_density, reference.output_density);
    assert_eq!(
        resurrected.included_source_classes,
        vec!["resistor thermal", "BSIM4 MOSFET thermal+flicker"]
    );
}
