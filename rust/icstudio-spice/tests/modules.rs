//! End-to-end module regressions: a three-inverter ring oscillator, a
//! five-transistor OTA with a unity-gain follower, and a six-transistor SRAM
//! bitcell.

use icstudio_spice::{Circuit, Complex, Element, MosfetModel, Waveform};

const VDD: f64 = 2.0;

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

/// Linear interpolation of the first upward crossing of `level`.
fn rising_crossings(times: &[f64], values: &[f64], level: f64) -> Vec<f64> {
    let mut crossings = Vec::new();
    for index in 1..values.len() {
        if values[index - 1] < level && values[index] >= level {
            let span = values[index] - values[index - 1];
            let fraction = if span > 0.0 {
                (level - values[index - 1]) / span
            } else {
                0.0
            };
            crossings.push(times[index - 1] + fraction * (times[index] - times[index - 1]));
        }
    }
    crossings
}

// ---------------------------------------------------------------------------
// Ring oscillator
// ---------------------------------------------------------------------------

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

const RING_STEP: f64 = 5.0e-11;
const RING_LOAD: f64 = 10.0e-12;

/// Three-inverter loop with load capacitors and a one-shot current kick that
/// breaks the symmetric metastable operating point.
fn ring_oscillator() -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let ground = circuit.ground();
    let nodes = [circuit.node("n1"), circuit.node("n2"), circuit.node("n3")];
    circuit.voltage_source("VDD", vdd, ground, VDD);
    inverter(&mut circuit, "1", nodes[0], nodes[1], vdd, ground);
    inverter(&mut circuit, "2", nodes[1], nodes[2], vdd, ground);
    inverter(&mut circuit, "3", nodes[2], nodes[0], vdd, ground);
    for (index, node) in nodes.iter().enumerate() {
        circuit.capacitor(&format!("CL{index}"), *node, ground, RING_LOAD);
    }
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
    circuit
}

/// 50% propagation delay of a loaded inverter driven by the output of an
/// identical inverter (a realistic input slope), for a rising (`input_high =
/// false`) or falling (`input_high = true`) input step.
fn inverter_delay(input_high: bool) -> f64 {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let input = circuit.node("in");
    let middle = circuit.node("mid");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, VDD);
    let (initial, pulsed) = if input_high { (VDD, 0.0) } else { (0.0, VDD) };
    let rise = 1.0e-10;
    circuit.voltage_pulse(
        "VIN", input, ground, initial, pulsed, 0.0, rise, 1.0e-6, 0.0,
    );
    circuit.mosfet("MN1", middle, input, ground, ground, 10.0, 1.0, nmos(0.02));
    circuit.mosfet("MP1", middle, input, vdd, vdd, 20.0, 1.0, pmos(0.02));
    circuit.capacitor("CL1", middle, ground, RING_LOAD);
    circuit.mosfet("MN2", output, middle, ground, ground, 10.0, 1.0, nmos(0.02));
    circuit.mosfet("MP2", output, middle, vdd, vdd, 20.0, 1.0, pmos(0.02));
    circuit.capacitor("CL2", output, ground, RING_LOAD);

    let result = circuit.transient(RING_STEP, 5.0e-8).unwrap();
    let times = &result.times;
    let middle_trace = result.trace("mid").unwrap();
    let output_trace = result.trace("out").unwrap();
    let level = VDD / 2.0;
    let crossing = |values: &[f64], rising: bool| {
        times
            .iter()
            .zip(values)
            .skip(1)
            .find(|(_, value)| {
                if rising {
                    **value >= level
                } else {
                    **value <= level
                }
            })
            .map(|(time, _)| *time)
            .unwrap()
    };
    // The first stage inverts the step, so the second input edge has the
    // opposite direction to the source edge.
    let input_crossing = crossing(middle_trace, input_high);
    let output_crossing = crossing(output_trace, !input_high);
    output_crossing - input_crossing
}

#[test]
fn ring_oscillator_oscillates_at_the_predicted_period() {
    let circuit = ring_oscillator();
    let result = circuit.transient(RING_STEP, 5.0e-7).unwrap();
    let times = &result.times;
    let trace = result.trace("n1").unwrap();

    // Bounded amplitude: every sample stays within the supply rails (1% slack)
    // and both rails are actually reached.
    let minimum = trace.iter().copied().fold(f64::INFINITY, f64::min);
    let maximum = trace.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    assert!(
        minimum >= -0.01 * VDD && maximum <= 1.01 * VDD,
        "unbounded amplitude {minimum}..{maximum}"
    );
    assert!(
        minimum < 0.05 * VDD && maximum > 0.95 * VDD,
        "both rails must be reached: {minimum}..{maximum}"
    );

    // Period from the last few rising crossings, after the oscillation has
    // reached its steady state.
    let crossings = rising_crossings(times, trace, VDD / 2.0);
    let settled: Vec<f64> = crossings
        .iter()
        .copied()
        .filter(|time| *time > 2.5e-7)
        .collect();
    assert!(
        settled.len() >= 2,
        "not enough steady-state crossings: {settled:?}"
    );
    let period = (settled.last().unwrap() - settled.first().unwrap()) / (settled.len() - 1) as f64;

    // One stage's rise plus fall delay: over one ring period each of the three
    // stages performs exactly one rise and one fall transition.
    let stage_delay = inverter_delay(false) + inverter_delay(true);
    let predicted = 3.0 * stage_delay;
    assert!(
        ((period - predicted) / predicted).abs() < 0.2,
        "period {period} vs predicted {predicted} (stage delay {stage_delay})"
    );
}

// ---------------------------------------------------------------------------
// Five-transistor OTA
// ---------------------------------------------------------------------------

const OTA_VDD: f64 = 1.8;

/// A five-transistor OTA: NMOS differential pair, PMOS current-mirror load,
/// NMOS tail source. `inm` is tied to `outp` when `follower` is set (unity-gain
/// feedback); otherwise `inm` is an independent source.
fn ota(input_plus: f64, input_minus: f64, follower: bool) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let inp = circuit.node("inp");
    let outp = circuit.node("outp");
    let outn = circuit.node("outn");
    let tail = circuit.node("tail");
    let vbias = circuit.node("vbias");
    let ground = circuit.ground();
    let inm = if follower { outp } else { circuit.node("inm") };
    circuit.voltage_source("VDD", vdd, ground, OTA_VDD);
    circuit.voltage_source("VBIAS", vbias, ground, 0.7);
    if follower {
        circuit.voltage_pulse(
            "VINP",
            inp,
            ground,
            input_plus,
            input_minus,
            0.0,
            1.0e-9,
            10.0e-6,
            0.0,
        );
    } else {
        circuit.voltage_source_ac("VINP", inp, ground, input_plus, Complex::real(1.0));
        circuit.voltage_source_ac("VINM", inm, ground, input_minus, Complex::ZERO);
    }
    let lambda = 0.01;
    circuit.mosfet("M5", tail, vbias, ground, ground, 4.0, 1.0, nmos(lambda));
    circuit.mosfet("M1", outn, inp, tail, ground, 10.0, 1.0, nmos(lambda));
    circuit.mosfet("M2", outp, inm, tail, ground, 10.0, 1.0, nmos(lambda));
    circuit.mosfet("M3", outn, outn, vdd, vdd, 20.0, 1.0, pmos(lambda));
    circuit.mosfet("M4", outp, outn, vdd, vdd, 20.0, 1.0, pmos(lambda));
    if follower {
        circuit.capacitor("CL", outp, ground, 1.0e-12);
    }
    circuit
}

#[test]
fn ota_has_finite_gain_and_correct_output_signs() {
    let circuit = ota(0.9, 0.9, false);
    let frequency = 1.0e3;
    let solution = circuit.ac(frequency).unwrap();
    let gain_n = solution.voltage("outn").unwrap();
    let gain_p = solution.voltage("outp").unwrap();
    // The mirror node is low impedance; only the mirror output is a high-gain
    // node, and both gains must be finite.
    for gain in [gain_n, gain_p] {
        assert!(
            gain.magnitude().is_finite(),
            "gain must be finite: {gain:?}"
        );
    }
    assert!(gain_p.magnitude() > 1.0, "gain must exceed one: {gain_p:?}");
    // `inp` is the non-inverting input: the mirror output follows it while the
    // diode-connected output is inverting.
    assert!(
        gain_n.re < 0.0,
        "outn must invert the non-inverting input: {gain_n:?}"
    );
    assert!(
        gain_p.re > 0.0,
        "outp must follow the non-inverting input: {gain_p:?}"
    );
}

#[test]
fn unity_gain_follower_settles_to_the_input() {
    let circuit = ota(0.9, 1.1, true);
    let point = circuit.operating_point().unwrap();
    let initial = point.voltage("outp").unwrap();
    assert!(
        initial > 0.1 && initial < OTA_VDD - 0.1,
        "output must be in range: {initial}"
    );

    let result = circuit.transient(1.0e-9, 2.0e-6).unwrap();
    let trace = result.trace("outp").unwrap();
    let settled = *trace.last().unwrap();
    let expected = 1.1;
    assert!(
        ((settled - expected) / expected).abs() < 0.01,
        "follower settled to {settled}, expected {expected}"
    );
}

// ---------------------------------------------------------------------------
// Six-transistor SRAM bitcell
// ---------------------------------------------------------------------------

const SRAM_VDD: f64 = 1.8;

struct SramNodes {
    vdd: usize,
    q: usize,
    wl: usize,
    bl: usize,
    blb: usize,
    ground: usize,
}

/// Cross-coupled inverters plus two access NMOS devices and storage caps.
fn sram_core() -> (Circuit, SramNodes) {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let q = circuit.node("q");
    let qb = circuit.node("qb");
    let wl = circuit.node("wl");
    let bl = circuit.node("bl");
    let blb = circuit.node("blb");
    let ground = circuit.ground();
    circuit.mosfet("N1", q, qb, ground, ground, 2.0, 1.0, nmos(0.0));
    circuit.mosfet("P1", q, qb, vdd, vdd, 1.0, 1.0, pmos(0.0));
    circuit.mosfet("N2", qb, q, ground, ground, 2.0, 1.0, nmos(0.0));
    circuit.mosfet("P2", qb, q, vdd, vdd, 1.0, 1.0, pmos(0.0));
    circuit.mosfet("A1", q, wl, bl, ground, 1.0, 1.0, nmos(0.0));
    circuit.mosfet("A2", qb, wl, blb, ground, 1.0, 1.0, nmos(0.0));
    circuit.capacitor("CQ", q, ground, 10.0e-15);
    circuit.capacitor("CQB", qb, ground, 10.0e-15);
    (
        circuit,
        SramNodes {
            vdd,
            q,
            wl,
            bl,
            blb,
            ground,
        },
    )
}

/// Adds a one-shot current kick into `q` that tips the cell into one state.
fn add_kick(circuit: &mut Circuit, node: usize, ground: usize, amplitude: f64) {
    circuit.current_source("KICK", node, ground, 0.0);
    for element in circuit.elements_mut() {
        if let Element::CurrentSource { name, waveform, .. } = element
            && name == "KICK"
        {
            *waveform = Some(Waveform::Pulse {
                initial: 0.0,
                pulsed: amplitude,
                delay: 0.0,
                rise: 0.0,
                fall: 0.0,
                width: 2.0e-9,
                period: 0.0,
            });
        }
    }
}

fn sram_source(circuit: &mut Circuit, name: &str, positive: usize, negative: usize, value: f64) {
    circuit.voltage_source(name, positive, negative, value);
}

/// Holds the word line low and latches the state chosen by the kick sign.
fn latched_state(kick: f64) -> (f64, f64) {
    let (mut circuit, nodes) = sram_core();
    sram_source(&mut circuit, "VDD", nodes.vdd, nodes.ground, SRAM_VDD);
    sram_source(&mut circuit, "WL", nodes.wl, nodes.ground, 0.0);
    sram_source(&mut circuit, "BL", nodes.bl, nodes.ground, 0.0);
    sram_source(&mut circuit, "BLB", nodes.blb, nodes.ground, 0.0);
    add_kick(&mut circuit, nodes.q, nodes.ground, kick);
    let result = circuit.transient(1.0e-11, 5.0e-8).unwrap();
    (
        *result.trace("q").unwrap().last().unwrap(),
        *result.trace("qb").unwrap().last().unwrap(),
    )
}

#[test]
fn sram_bitcell_has_two_symmetric_stable_states() {
    let (q_one, qb_one) = latched_state(1.0e-5);
    let (q_zero, qb_zero) = latched_state(-1.0e-5);

    assert!(
        q_one > 0.9 * SRAM_VDD && qb_one < 0.1 * SRAM_VDD,
        "positive kick must latch q high: {q_one}, {qb_one}"
    );
    assert!(
        q_zero < 0.1 * SRAM_VDD && qb_zero > 0.9 * SRAM_VDD,
        "negative kick must latch q low: {q_zero}, {qb_zero}"
    );
    // The storage nodes are complementary and the two states mirror.
    assert!((q_one + qb_one - SRAM_VDD).abs() < 0.05 * SRAM_VDD);
    assert!((q_zero + qb_zero - SRAM_VDD).abs() < 0.05 * SRAM_VDD);
    assert!((q_one - qb_zero).abs() < 1.0e-3, "{q_one} vs {qb_zero}");
    assert!((qb_one - q_zero).abs() < 1.0e-3, "{qb_one} vs {q_zero}");
}

/// Latches with the kick, then asserts the word line while the bit lines
/// drive the opposite state.
fn written_state(kick: f64, bl: f64, blb: f64) -> (f64, f64) {
    let (mut circuit, nodes) = sram_core();
    sram_source(&mut circuit, "VDD", nodes.vdd, nodes.ground, SRAM_VDD);
    add_kick(&mut circuit, nodes.q, nodes.ground, kick);
    let delay = 1.0e-8;
    let rise = 1.0e-10;
    let width = 1.0e-8;
    circuit.voltage_pulse(
        "WL",
        nodes.wl,
        nodes.ground,
        0.0,
        SRAM_VDD,
        delay,
        rise,
        width,
        0.0,
    );
    circuit.voltage_pulse(
        "BL",
        nodes.bl,
        nodes.ground,
        SRAM_VDD,
        bl,
        delay,
        rise,
        width,
        0.0,
    );
    circuit.voltage_pulse(
        "BLB",
        nodes.blb,
        nodes.ground,
        0.0,
        blb,
        delay,
        rise,
        width,
        0.0,
    );
    let result = circuit.transient(1.0e-11, 5.0e-8).unwrap();
    (
        *result.trace("q").unwrap().last().unwrap(),
        *result.trace("qb").unwrap().last().unwrap(),
    )
}

#[test]
fn sram_word_line_write_flips_the_stored_bit() {
    // Start from q = 1 and write 0.
    let (q, qb) = written_state(1.0e-5, 0.0, SRAM_VDD);
    assert!(
        q < 0.1 * SRAM_VDD && qb > 0.9 * SRAM_VDD,
        "write 0 must flip q high to low: {q}, {qb}"
    );
    // Start from q = 0 and write 1.
    let (q, qb) = written_state(-1.0e-5, SRAM_VDD, 0.0);
    assert!(
        q > 0.9 * SRAM_VDD && qb < 0.1 * SRAM_VDD,
        "write 1 must flip q low to high: {q}, {qb}"
    );
}
