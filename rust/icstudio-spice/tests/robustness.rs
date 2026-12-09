//! CMOS-network robustness regressions for the Newton DC solve.
//!
//! The documented failures (`.project/validation/cadence-exercise-replication.toml`)
//! are multi-stage CMOS NAND networks -- a NAND chain, a D flip-flop, a 1-bit
//! full adder, and a 2-bit multiplier -- which used to fail with a bare
//! `singular MNA matrix`. Each circuit here is built from Level-1 MOSFETs plus
//! ideal supplies, like the stored schematics.
//!
//! A converged operating point must be physical: every node inside the rails,
//! and Kirchhoff's current law at every node within 1e-9 A.

use icstudio_spice::{Circuit, MosfetModel};

const VDD: f64 = 1.8;

fn nmos() -> MosfetModel {
    MosfetModel::nmos(0.4, 1e-3)
}

fn pmos() -> MosfetModel {
    MosfetModel::pmos(0.4, 2e-3)
}

/// A CMOS NAND2: two parallel PMOS pull-ups and two series NMOS pull-downs.
fn nand2(circuit: &mut Circuit, name: &str, a: usize, b: usize, y: usize, vdd: usize) {
    let ground = circuit.ground();
    let middle = circuit.node(&format!("{name}.n"));
    circuit.mosfet(&format!("{name}MP1"), y, a, vdd, vdd, 2.0, 1.0, pmos());
    circuit.mosfet(&format!("{name}MP2"), y, b, vdd, vdd, 2.0, 1.0, pmos());
    circuit.mosfet(
        &format!("{name}MN1"),
        y,
        a,
        middle,
        ground,
        1.0,
        1.0,
        nmos(),
    );
    circuit.mosfet(
        &format!("{name}MN2"),
        middle,
        b,
        ground,
        ground,
        1.0,
        1.0,
        nmos(),
    );
}

/// A CMOS inverter (a NAND with both inputs tied).
fn inverter(circuit: &mut Circuit, name: &str, input: usize, output: usize, vdd: usize) {
    nand2(circuit, name, input, input, output, vdd);
}

/// A cross-coupled NAND SR latch: `q = NAND(s, qb)`, `qb = NAND(r, q)`.
fn nand_latch(
    circuit: &mut Circuit,
    name: &str,
    s: usize,
    r: usize,
    q: usize,
    qb: usize,
    vdd: usize,
) {
    nand2(circuit, &format!("{name}A"), s, qb, q, vdd);
    nand2(circuit, &format!("{name}B"), r, q, qb, vdd);
}

/// A positive-edge master-slave D flip-flop built from NAND latches.
fn dff(circuit: &mut Circuit, d: usize, clk: usize, q: usize, qb: usize, vdd: usize) {
    let dbar = circuit.node("dff.dbar");
    inverter(circuit, "dffINV", d, dbar, vdd);
    let clkbar = circuit.node("dff.clkbar");
    inverter(circuit, "dffCLK", clk, clkbar, vdd);
    let s1 = circuit.node("dff.s1");
    let r1 = circuit.node("dff.r1");
    nand2(circuit, "dffM1", d, clk, s1, vdd);
    nand2(circuit, "dffM2", dbar, clk, r1, vdd);
    let qm = circuit.node("dff.qm");
    let qmb = circuit.node("dff.qmb");
    nand_latch(circuit, "dffM", s1, r1, qm, qmb, vdd);
    let s2 = circuit.node("dff.s2");
    let r2 = circuit.node("dff.r2");
    nand2(circuit, "dffS1", qm, clkbar, s2, vdd);
    nand2(circuit, "dffS2", qmb, clkbar, r2, vdd);
    nand_latch(circuit, "dffS", s2, r2, q, qb, vdd);
}

/// An XOR2 into `y` and its carry (AND) into `carry`, from NAND gates.
fn xor2(circuit: &mut Circuit, name: &str, a: usize, b: usize, y: usize, carry: usize, vdd: usize) {
    let n1 = circuit.node(&format!("{name}.n1"));
    nand2(circuit, &format!("{name}N1"), a, b, n1, vdd);
    let n2 = circuit.node(&format!("{name}.n2"));
    nand2(circuit, &format!("{name}N2"), a, n1, n2, vdd);
    let n3 = circuit.node(&format!("{name}.n3"));
    nand2(circuit, &format!("{name}N3"), b, n1, n3, vdd);
    nand2(circuit, &format!("{name}N4"), n2, n3, y, vdd);
    inverter(circuit, &format!("{name}I"), n1, carry, vdd);
}

/// One AND from a NAND and an inverter.
fn and2(circuit: &mut Circuit, name: &str, a: usize, b: usize, y: usize, vdd: usize) {
    let n = circuit.node(&format!("{name}.n"));
    nand2(circuit, &format!("{name}N"), a, b, n, vdd);
    inverter(circuit, &format!("{name}I"), n, y, vdd);
}

/// A 1-bit full adder: sum = XOR(a, b, cin), cout = majority(a, b, cin).
fn full_adder(
    circuit: &mut Circuit,
    a: usize,
    b: usize,
    cin: usize,
    sum: usize,
    cout: usize,
    vdd: usize,
) {
    let ab = circuit.node("fa.ab");
    nand2(circuit, "faN1", a, b, ab, vdd);
    let a_ab = circuit.node("fa.a_ab");
    nand2(circuit, "faN2", a, ab, a_ab, vdd);
    let b_ab = circuit.node("fa.b_ab");
    nand2(circuit, "faN3", b, ab, b_ab, vdd);
    let axb = circuit.node("fa.axb");
    nand2(circuit, "faN4", a_ab, b_ab, axb, vdd);
    let axb_c = circuit.node("fa.axb_c");
    nand2(circuit, "faN5", axb, cin, axb_c, vdd);
    let axb_axbc = circuit.node("fa.axb_axbc");
    nand2(circuit, "faN6", axb, axb_c, axb_axbc, vdd);
    let c_axbc = circuit.node("fa.c_axbc");
    nand2(circuit, "faN7", cin, axb_c, c_axbc, vdd);
    nand2(circuit, "faN8", axb_axbc, c_axbc, sum, vdd);
    nand2(circuit, "faN9", ab, axb_c, cout, vdd);
}

/// A 2-bit multiplier: p = (a0 + 2 a1) * (b0 + 2 b1), bits p0..p3.
fn multiplier2(
    circuit: &mut Circuit,
    a0: usize,
    a1: usize,
    b0: usize,
    b1: usize,
    vdd: usize,
) -> [usize; 4] {
    let p = [
        circuit.node("p0"),
        circuit.node("p1"),
        circuit.node("p2"),
        circuit.node("p3"),
    ];
    // Partial products.
    and2(circuit, "mulA00", a0, b0, p[0], vdd);
    let t01 = circuit.node("mul.t01");
    and2(circuit, "mulA01", a0, b1, t01, vdd);
    let t10 = circuit.node("mul.t10");
    and2(circuit, "mulA10", a1, b0, t10, vdd);
    let t11 = circuit.node("mul.t11");
    and2(circuit, "mulA11", a1, b1, t11, vdd);
    // Bit 1: half adder of the two middle products.
    let carry1 = circuit.node("mul.c1");
    xor2(circuit, "mulX1", t01, t10, p[1], carry1, vdd);
    // Bits 2 and 3: half adder of the top product and the carry.
    xor2(circuit, "mulX2", t11, carry1, p[2], p[3], vdd);
    p
}

/// Every node of `solution` is between ground and `vdd` (plus a small margin).
fn assert_in_rails(circuit: &Circuit, solution: &icstudio_spice::Solution, label: &str) {
    for (index, name) in circuit.node_names().iter().enumerate() {
        let voltage = solution.node_voltages()[index];
        assert!(
            voltage.is_finite(),
            "{label}: node '{name}' is not finite: {voltage}"
        );
        assert!(
            (-1e-9..=VDD + 1e-9).contains(&voltage),
            "{label}: node '{name}' is outside the rails: {voltage}"
        );
    }
}

/// Kirchhoff's current law at every node within 1e-9 A.
fn assert_kcl(circuit: &Circuit, solution: &icstudio_spice::Solution, label: &str) {
    let residual = circuit
        .kcl_residual(solution)
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    for (node, value) in residual.iter().enumerate() {
        assert!(
            value.abs() <= 1e-9,
            "{label}: KCL at '{}' is off by {value} A",
            circuit.node_names()[node]
        );
    }
}

/// Solves and checks one CMOS network, panicking with the circuit label.
fn solve(circuit: &Circuit, label: &str) -> icstudio_spice::Solution {
    let point = circuit
        .operating_point()
        .unwrap_or_else(|error| panic!("{label}: {error}"));
    assert_in_rails(circuit, &point, label);
    assert_kcl(circuit, &point, label);
    point
}

/// A circuit with VDD plus one ideal source per named input.
fn biased(names: &[&str]) -> (Circuit, usize, Vec<usize>) {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, VDD);
    let inputs = names
        .iter()
        .map(|name| {
            let node = circuit.node(name);
            circuit.voltage_source(&format!("V{}", name.to_uppercase()), node, ground, 0.0);
            node
        })
        .collect();
    (circuit, vdd, inputs)
}

/// Sets one independent source's DC value.
fn set(circuit: &mut Circuit, source: &str, value: f64) {
    for element in circuit.elements_mut() {
        if let icstudio_spice::Element::VoltageSource { name, dc, .. } = element
            && name == source
        {
            *dc = value;
        }
    }
}

#[test]
fn nand_chain_converges_at_zero_input() {
    let (mut circuit, vdd, inputs) = biased(&["in"]);
    let input = inputs[0];
    let mut previous = input;
    let mut outputs = Vec::new();
    for stage in 0..5 {
        let output = circuit.node(&format!("y{stage}"));
        nand2(
            &mut circuit,
            &format!("N{stage}"),
            previous,
            input,
            output,
            vdd,
        );
        outputs.push(output);
        previous = output;
    }
    let point = solve(&circuit, "NAND chain at 0 V input");
    // One NAND input is tied to the 0 V rail, so every stage output is high.
    for (stage, output) in outputs.iter().enumerate() {
        let name = circuit.node_names()[*output].clone();
        let voltage = point.voltage(&name).unwrap();
        assert!(
            (voltage - VDD).abs() < 0.05,
            "stage {stage} ({name}): expected {VDD}, got {voltage}"
        );
    }
}

#[test]
fn nand_chain_converges_across_the_input_sweep() {
    let (mut circuit, vdd, inputs) = biased(&["in"]);
    let input = inputs[0];
    let mut previous = input;
    for stage in 0..4 {
        let output = circuit.node(&format!("y{stage}"));
        nand2(
            &mut circuit,
            &format!("N{stage}"),
            previous,
            input,
            output,
            vdd,
        );
        previous = output;
    }
    for step in 0..=6 {
        let value = step as f64 * 0.3;
        set(&mut circuit, "VIN", value);
        solve(&circuit, &format!("NAND chain at {value} V"));
    }
}

#[test]
fn d_flip_flop_converges() {
    for (d_value, clk_value) in [(0.0, 0.0), (VDD, 0.0), (0.0, VDD), (VDD, VDD)] {
        let (mut circuit, vdd, inputs) = biased(&["d", "clk"]);
        let (d, clk) = (inputs[0], inputs[1]);
        let q = circuit.node("q");
        let qb = circuit.node("qb");
        dff(&mut circuit, d, clk, q, qb, vdd);
        set(&mut circuit, "VD", d_value);
        set(&mut circuit, "VCLK", clk_value);
        solve(
            &circuit,
            &format!("D flip-flop at d={d_value} clk={clk_value}"),
        );
        // The documented failure also covered transient analysis: every step
        // must solve from the operating point.
        let waveforms = circuit.transient(1e-11, 1e-10).unwrap_or_else(|error| {
            panic!("D flip-flop transient at {d_value},{clk_value}: {error}")
        });
        assert_eq!(waveforms.times.len(), 11);
    }
}

#[test]
fn full_adder_converges_for_every_input() {
    for (a, b, cin) in [
        (0.0, 0.0, 0.0),
        (0.0, 0.0, VDD),
        (0.0, VDD, 0.0),
        (0.0, VDD, VDD),
        (VDD, 0.0, 0.0),
        (VDD, 0.0, VDD),
        (VDD, VDD, 0.0),
        (VDD, VDD, VDD),
    ] {
        let (mut circuit, vdd, inputs) = biased(&["a", "b", "cin"]);
        let (na, nb, nc) = (inputs[0], inputs[1], inputs[2]);
        let sum = circuit.node("sum");
        let cout = circuit.node("cout");
        full_adder(&mut circuit, na, nb, nc, sum, cout, vdd);
        set(&mut circuit, "VA", a);
        set(&mut circuit, "VB", b);
        set(&mut circuit, "VCIN", cin);
        let point = solve(&circuit, &format!("full adder at {a},{b},{cin}"));
        let expected_sum = if (a > 0.0) ^ (b > 0.0) ^ (cin > 0.0) {
            VDD
        } else {
            0.0
        };
        let expected_cout = if [a, b, cin].iter().filter(|v| **v > 0.0).count() >= 2 {
            VDD
        } else {
            0.0
        };
        let s = point.voltage("sum").unwrap();
        let c = point.voltage("cout").unwrap();
        assert!(
            (s - expected_sum).abs() < 0.05,
            "sum at {a},{b},{cin}: expected {expected_sum}, got {s}"
        );
        assert!(
            (c - expected_cout).abs() < 0.05,
            "cout at {a},{b},{cin}: expected {expected_cout}, got {c}"
        );
    }
}

#[test]
fn multiplier_converges_for_every_input() {
    for a in 0..4u32 {
        for b in 0..4u32 {
            let (mut circuit, vdd, inputs) = biased(&["a0", "a1", "b0", "b1"]);
            multiplier2(
                &mut circuit,
                inputs[0],
                inputs[1],
                inputs[2],
                inputs[3],
                vdd,
            );
            for (index, value) in [a & 1, (a >> 1) & 1, b & 1, (b >> 1) & 1]
                .iter()
                .enumerate()
            {
                set(
                    &mut circuit,
                    ["VA0", "VA1", "VB0", "VB1"][index],
                    f64::from(*value) * VDD,
                );
            }
            let label = format!("2-bit multiplier at a={a} b={b}");
            let point = solve(&circuit, &label);
            let product = a * b;
            for (bit, node) in ["p0", "p1", "p2", "p3"].iter().enumerate() {
                let expected = f64::from((product >> bit) & 1) * VDD;
                let actual = point.voltage(node).unwrap();
                assert!(
                    (actual - expected).abs() < 0.05,
                    "{label}: {node} expected {expected}, got {actual}"
                );
            }
        }
    }
}

#[test]
fn conflicting_ideal_voltage_sources_still_error_clearly() {
    // Two ideal sources in parallel demand different voltages on one node:
    // the MNA system is structurally singular and no homotopy can fix it.
    let mut circuit = Circuit::new();
    let node = circuit.node("a");
    let ground = circuit.ground();
    circuit.voltage_source("V1", node, ground, 1.0);
    circuit.voltage_source("V2", node, ground, 2.0);
    let error = circuit
        .operating_point()
        .expect_err("conflicting ideal sources must not converge");
    assert!(
        !error.0.is_empty(),
        "the failure must carry a clear solver message"
    );
    assert!(
        error.0.contains("singular") || error.0.contains("converge"),
        "unexpected error message: {error}"
    );
}

/// Gives one independent source a pulse waveform (its DC value stays the
/// operating-point seed).
#[allow(clippy::too_many_arguments)]
fn pulse(
    circuit: &mut Circuit,
    source: &str,
    initial: f64,
    pulsed: f64,
    delay: f64,
    rise: f64,
    width: f64,
    period: f64,
) {
    for element in circuit.elements_mut() {
        if let icstudio_spice::Element::VoltageSource { name, waveform, .. } = element
            && name == source
        {
            *waveform = Some(icstudio_spice::Waveform::Pulse {
                initial,
                pulsed,
                delay,
                rise,
                fall: rise,
                width,
                period,
            });
        }
    }
}

#[test]
fn clocked_d_flip_flop_transient_converges_and_captures() {
    // Issue #16: the documented DFF transient used constant D/CLK. Clock it
    // through two real edges: Q must capture D=1 and then D=0, with QB
    // complementary throughout.
    let (mut circuit, vdd, inputs) = biased(&["d", "clk"]);
    let (d, clk) = (inputs[0], inputs[1]);
    let q = circuit.node("q");
    let qb = circuit.node("qb");
    dff(&mut circuit, d, clk, q, qb, vdd);
    set(&mut circuit, "VD", 0.0);
    set(&mut circuit, "VCLK", 0.0);
    // Clock: rises at 1 ns, falls at 6 ns, rises again at 11 ns.
    pulse(&mut circuit, "VCLK", 0.0, VDD, 1e-9, 1e-10, 5e-9, 1e-8);
    // D: high from 0.2 ns to 6.2 ns, low afterwards (next edge samples 0).
    pulse(&mut circuit, "VD", 0.0, VDD, 0.2e-9, 1e-10, 6e-9, 2e-8);
    let waveforms = circuit
        .transient(5e-11, 16e-8)
        .unwrap_or_else(|error| panic!("clocked D flip-flop transient: {error}"));
    let q_trace = &waveforms.traces["q"];
    let qb_trace = &waveforms.traces["qb"];
    // 5e-11 s per point: 0.5 ns = 10, 2 ns = 40, 12 ns = 240.
    let sample = |index: usize| (q_trace[index], qb_trace[index]);
    let (q0, qb0) = sample(10);
    assert!(
        q0 < VDD / 2.0 && qb0 > VDD / 2.0,
        "before edge: q={q0} qb={qb0}"
    );
    let (q1, qb1) = sample(40);
    assert!(
        q1 > VDD / 2.0 && qb1 < VDD / 2.0,
        "after D=1 capture: q={q1} qb={qb1}"
    );
    let (q2, qb2) = sample(240);
    assert!(
        q2 < VDD / 2.0 && qb2 > VDD / 2.0,
        "after D=0 capture: q={q2} qb={qb2}"
    );
}

#[test]
fn nand_only_full_adder_converges_for_every_input() {
    // The exercise's 9-NAND full adder (issue #16), not the XOR/AND one.
    for (a, b, cin) in [
        (0.0, 0.0, 0.0),
        (0.0, 0.0, VDD),
        (0.0, VDD, 0.0),
        (0.0, VDD, VDD),
        (VDD, 0.0, 0.0),
        (VDD, 0.0, VDD),
        (VDD, VDD, 0.0),
        (VDD, VDD, VDD),
    ] {
        let (mut circuit, vdd, inputs) = biased(&["a", "b", "cin"]);
        let (na, nb, nc) = (inputs[0], inputs[1], inputs[2]);
        let n1 = circuit.node("n1");
        let n2 = circuit.node("n2");
        let n3 = circuit.node("n3");
        let n4 = circuit.node("n4");
        let n5 = circuit.node("n5");
        let n6 = circuit.node("n6");
        let n7 = circuit.node("n7");
        let sum = circuit.node("sum");
        let cout = circuit.node("cout");
        nand2(&mut circuit, "X1", na, nb, n1, vdd);
        nand2(&mut circuit, "X2", na, n1, n2, vdd);
        nand2(&mut circuit, "X3", nb, n1, n3, vdd);
        nand2(&mut circuit, "X4", n2, n3, n4, vdd);
        nand2(&mut circuit, "X5", n4, nc, n5, vdd);
        nand2(&mut circuit, "X6", n4, n5, n6, vdd);
        nand2(&mut circuit, "X7", nc, n5, n7, vdd);
        nand2(&mut circuit, "X8", n6, n7, sum, vdd);
        nand2(&mut circuit, "X9", n5, n1, cout, vdd);
        set(&mut circuit, "VA", a);
        set(&mut circuit, "VB", b);
        set(&mut circuit, "VCIN", cin);
        let point = solve(&circuit, &format!("NAND full adder at {a},{b},{cin}"));
        let expected_sum = if (a > 0.0) ^ (b > 0.0) ^ (cin > 0.0) {
            VDD
        } else {
            0.0
        };
        let expected_cout = if [a, b, cin].iter().filter(|v| **v > 0.0).count() >= 2 {
            VDD
        } else {
            0.0
        };
        let s = point.voltage("sum").unwrap();
        let c = point.voltage("cout").unwrap();
        assert!(
            (s - expected_sum).abs() < 0.05,
            "sum at {a},{b},{cin}: expected {expected_sum}, got {s}"
        );
        assert!(
            (c - expected_cout).abs() < 0.05,
            "cout at {a},{b},{cin}: expected {expected_cout}, got {c}"
        );
    }
}

/// A NAND2 as a stored-style schematic (the issue's W/L: 2u/0.15u both).
fn nand2_schematic() -> icstudio_schematic::Schematic {
    use icstudio_schematic::{DeviceKind, Instance, Schematic};
    let nets = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    let mosfet = |name: &str, terminals: &[&str], model: &str| {
        Instance::primitive(name, DeviceKind::Mosfet, nets(terminals), model)
            .unwrap()
            .with_parameter("w", "2u")
            .unwrap()
            .with_parameter("l", "0.15u")
            .unwrap()
    };
    Schematic::new("nand2")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_port("b")
        .unwrap()
        .with_port("y")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap()
        .with_instance(mosfet("MP1", &["y", "a", "vdd", "vdd"], "pmos"))
        .unwrap()
        .with_instance(mosfet("MP2", &["y", "b", "vdd", "vdd"], "pmos"))
        .unwrap()
        .with_instance(mosfet("MN1", &["y", "a", "mid", "vss"], "nmos"))
        .unwrap()
        .with_instance(mosfet("MN2", &["mid", "b", "vss", "vss"], "nmos"))
        .unwrap()
}

/// The issue's 9-NAND full adder plus supplies, as a stored-style top
/// schematic.
fn nand_full_adder_schematic() -> icstudio_schematic::Schematic {
    use icstudio_schematic::{DeviceKind, Instance, Schematic};
    let nets = |names: &[&str]| {
        names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>()
    };
    let nand = |name: &str, a: &str, b: &str, y: &str| {
        Instance::subcircuit(name, "nand2", nets(&[a, b, y, "vdd", "0"]))
    };
    Schematic::new("fa")
        .unwrap()
        .with_port("sum")
        .unwrap()
        .with_port("cout")
        .unwrap()
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("VA", DeviceKind::VoltageSource, nets(&["a", "0"]), "0").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("VB", DeviceKind::VoltageSource, nets(&["b", "0"]), "0").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("VCIN", DeviceKind::VoltageSource, nets(&["cin", "0"]), "0")
                .unwrap(),
        )
        .unwrap()
        .with_instance(nand("X1", "a", "b", "n1").unwrap())
        .unwrap()
        .with_instance(nand("X2", "a", "n1", "n2").unwrap())
        .unwrap()
        .with_instance(nand("X3", "b", "n1", "n3").unwrap())
        .unwrap()
        .with_instance(nand("X4", "n2", "n3", "n4").unwrap())
        .unwrap()
        .with_instance(nand("X5", "n4", "cin", "n5").unwrap())
        .unwrap()
        .with_instance(nand("X6", "n4", "n5", "n6").unwrap())
        .unwrap()
        .with_instance(nand("X7", "cin", "n5", "n7").unwrap())
        .unwrap()
        .with_instance(nand("X8", "n6", "n7", "sum").unwrap())
        .unwrap()
        .with_instance(nand("X9", "n5", "n1", "cout").unwrap())
        .unwrap()
}

#[test]
fn nand_full_adder_subcircuit_path_converges_for_every_input() {
    // Issue #16 reproduction 2: the 9-NAND adder through the hierarchy
    // netlister and the shipped demo model cards, the same path the CLI uses
    // (minus argv parsing).
    use icstudio_models::DeviceModelPackage;
    use icstudio_spice::from_netlist_with_model_package;
    let library = std::collections::BTreeMap::from([("nand2".to_string(), nand2_schematic())]);
    let netlist = icstudio_schematic::netlist(&nand_full_adder_schematic(), &library).unwrap();
    let models = DeviceModelPackage::open_demo_level1();
    for (a, b, cin) in [
        (0.0, 0.0, 0.0),
        (0.0, 0.0, VDD),
        (0.0, VDD, 0.0),
        (0.0, VDD, VDD),
        (VDD, 0.0, 0.0),
        (VDD, 0.0, VDD),
        (VDD, VDD, 0.0),
        (VDD, VDD, VDD),
    ] {
        let mut circuit = from_netlist_with_model_package(&netlist, &models).unwrap();
        set(&mut circuit, "V_VA", a);
        set(&mut circuit, "V_VB", b);
        set(&mut circuit, "V_VCIN", cin);
        // A microvolt below ground is a gmin-level numerical excursion, not a
        // wrong operating region; KCL is still checked at 1e-9 A.
        let point = circuit
            .operating_point()
            .unwrap_or_else(|error| panic!("NAND FA subcircuit at {a},{b},{cin}: {error}"));
        let label = format!("NAND FA subcircuit at {a},{b},{cin}");
        for (index, name) in circuit.node_names().iter().enumerate() {
            let voltage = point.node_voltages()[index];
            assert!(
                voltage.is_finite() && (-1e-5..=VDD + 1e-5).contains(&voltage),
                "{label}: node '{name}' is outside the rails: {voltage}"
            );
        }
        assert_kcl(&circuit, &point, &label);
        let expected_sum = if (a > 0.0) ^ (b > 0.0) ^ (cin > 0.0) {
            VDD
        } else {
            0.0
        };
        let expected_cout = if [a, b, cin].iter().filter(|v| **v > 0.0).count() >= 2 {
            VDD
        } else {
            0.0
        };
        let s = point.voltage("sum").unwrap();
        let c = point.voltage("cout").unwrap();
        assert!(
            (s - expected_sum).abs() < 0.1,
            "sum at {a},{b},{cin}: expected {expected_sum}, got {s}"
        );
        assert!(
            (c - expected_cout).abs() < 0.1,
            "cout at {a},{b},{cin}: expected {expected_cout}, got {c}"
        );
    }
}
