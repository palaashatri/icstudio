//! FastSPICE reference slice: deterministic hypergraph partitioning,
//! repeated-instance fingerprint grouping, exact LU reuse accounting,
//! accuracy-mode reporting, and partitioned == monolithic operating points.

use icstudio_platform::json::{JsonValue, parse};
use icstudio_spice::{AccuracyMode, Circuit, DiodeModel, MAX_REPORT_BLOCKS, MosfetModel};

fn add_inverter(circuit: &mut Circuit, tag: &str, width: f64, input: f64) {
    let vdd = circuit.node(&format!("vdd{tag}"));
    let gate = circuit.node(&format!("in{tag}"));
    let output = circuit.node(&format!("out{tag}"));
    let ground = circuit.ground();
    circuit.voltage_source(&format!("VDD{tag}"), vdd, ground, 1.8);
    circuit.voltage_source(&format!("VIN{tag}"), gate, ground, input);
    circuit.mosfet(
        &format!("MP{tag}"),
        output,
        gate,
        vdd,
        vdd,
        width,
        1.0,
        MosfetModel::pmos(0.4, 2e-3),
    );
    circuit.mosfet(
        &format!("MN{tag}"),
        output,
        gate,
        ground,
        ground,
        width,
        1.0,
        MosfetModel::nmos(0.4, 1e-3),
    );
}

/// Two electrically separate inverters that share only ground.
fn two_inverters(first_width: f64, second_width: f64) -> Circuit {
    let mut circuit = Circuit::new();
    add_inverter(&mut circuit, "a", first_width, 0.9);
    add_inverter(&mut circuit, "b", second_width, 0.9);
    circuit
}

/// A chain of `count` inverters that all share one supply net.
fn inverter_chain(count: usize) -> Circuit {
    let mut circuit = Circuit::new();
    let vdd = circuit.node("vdd");
    let ground = circuit.ground();
    circuit.voltage_source("VDD", vdd, ground, 1.8);
    let nets: Vec<usize> = (0..=count)
        .map(|index| circuit.node(&format!("n{index}")))
        .collect();
    for stage in 0..count {
        let input = nets[stage];
        let output = nets[stage + 1];
        circuit.mosfet(
            &format!("MP{stage}"),
            output,
            input,
            vdd,
            vdd,
            1.0,
            1.0,
            MosfetModel::pmos(0.4, 2e-3),
        );
        circuit.mosfet(
            &format!("MN{stage}"),
            output,
            input,
            ground,
            ground,
            1.0,
            1.0,
            MosfetModel::nmos(0.4, 1e-3),
        );
    }
    // Close the ring: the last output drives the first input.
    circuit.resistor("RCLOSE", nets[count], nets[0], 1.0);
    circuit
}

/// A grounded RC ladder driven by one voltage source.
fn rc_ladder(stages: usize) -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 1.0);
    let mut previous = input;
    for index in 0..stages {
        let next = circuit.node(&format!("n{index}"));
        circuit.resistor(&format!("R{index}"), previous, next, 1_000.0);
        circuit.capacitor(&format!("C{index}"), next, ground, 1e-9);
        previous = next;
    }
    circuit.resistor("RL", previous, ground, 1_000.0);
    circuit
}

/// A mixed RLC branch with both a voltage-source and an inductor branch
/// unknown.
fn mixed_rlc() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let middle = circuit.node("mid");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 1.0);
    circuit.resistor("R1", input, middle, 10.0);
    circuit.inductor("L1", middle, output, 1e-3);
    circuit.capacitor("C1", output, ground, 1e-6);
    circuit.resistor("R2", output, ground, 100.0);
    circuit
}

/// A diode clamp, the nonlinear circuit of the accuracy-mode regressions.
fn diode_clamp() -> Circuit {
    let mut circuit = Circuit::new();
    let input = circuit.node("in");
    let output = circuit.node("out");
    let ground = circuit.ground();
    circuit.voltage_source("V1", input, ground, 5.0);
    circuit.resistor("R1", input, output, 1000.0);
    circuit.diode("D1", output, ground, DiodeModel::default());
    circuit
}

fn sorted<T: Ord>(values: &[T]) -> bool {
    values.windows(2).all(|pair| pair[0] <= pair[1])
}

#[test]
fn partitioning_is_deterministic_and_counts_blocks() {
    let two = two_inverters(1.0, 1.0);
    let first = two.partition();
    let second = two.partition();
    assert_eq!(first, second, "partitioning is deterministic");
    assert_eq!(first.blocks.len(), 2);
    assert_eq!(first.blocks[0].elements, [0, 1, 2, 3]);
    assert_eq!(first.blocks[1].elements, [4, 5, 6, 7]);
    assert_eq!(
        first
            .blocks
            .iter()
            .map(|block| block.index)
            .collect::<Vec<_>>(),
        [0, 1]
    );
    for block in &first.blocks {
        assert!(sorted(&block.elements));
        assert!(sorted(&block.nodes));
        assert!(sorted(&block.boundary_nodes));
    }

    // A closed chain is one connected component.
    assert_eq!(inverter_chain(3).partition().blocks.len(), 1);
    // So is a ladder.
    assert_eq!(rc_ladder(8).partition().blocks.len(), 1);
    // And a mixed RLC branch.
    assert_eq!(mixed_rlc().partition().blocks.len(), 1);
}

#[test]
fn cross_nets_counts_shared_reference_nets() {
    // Two separate inverters share only the global ground reference.
    let two = two_inverters(1.0, 1.0).partition();
    assert_eq!(two.cross_nets, 1);
    for block in &two.blocks {
        assert_eq!(block.boundary_nodes, [0]);
        assert!(block.nodes.contains(&0));
    }

    // A single connected block has no crossing net.
    let ring = inverter_chain(3).partition();
    assert_eq!(ring.cross_nets, 0);
    assert!(ring.blocks[0].boundary_nodes.is_empty());
    let ladder = rc_ladder(8).partition();
    assert_eq!(ladder.cross_nets, 0);
}

#[test]
fn repeated_instances_group_identical_blocks_only() {
    let identical = two_inverters(1.0, 1.0);
    let repeated = identical.repeated_instances(&identical.partition());
    assert_eq!(repeated.groups.len(), 1);
    assert_eq!(repeated.groups[0].count, 2);
    assert_eq!(repeated.groups[0].blocks, [0, 1]);
    assert_eq!(repeated.unique, 0);
    assert_eq!(repeated.repeated, 2);

    // A different gate width changes the fingerprint.
    let different = two_inverters(1.0, 2.0);
    let repeated = different.repeated_instances(&different.partition());
    assert_eq!(repeated.groups.len(), 2);
    assert_eq!(repeated.unique, 2);
    assert_eq!(repeated.repeated, 0);
    assert_ne!(
        repeated.groups[0].fingerprint,
        repeated.groups[1].fingerprint
    );
}

#[test]
fn partitioned_matches_monolithic_operating_point() {
    fn check(circuit: &Circuit, label: &str) {
        let monolithic = circuit.operating_point().unwrap();
        for mode in [AccuracyMode::Moderate, AccuracyMode::Conservative] {
            let outcome = circuit
                .fastspice_operating_point_with_accuracy(mode)
                .unwrap_or_else(|error| panic!("{label} {mode:?}: {error}"));
            assert!(outcome.report.converged, "{label} {mode:?} converged");
            for (index, name) in circuit.node_names().iter().enumerate() {
                let expected = monolithic.node_voltages()[index];
                let actual = outcome.solution.node_voltages()[index];
                let tolerance = 1e-6 * expected.abs() + 1e-9;
                assert!(
                    (actual - expected).abs() <= tolerance,
                    "{label} {mode:?} node '{name}': {actual} vs {expected}"
                );
            }
        }
    }
    check(&rc_ladder(8), "RC ladder");
    check(&two_inverters(1.0, 1.0), "two isolated inverters");
    check(&inverter_chain(3), "3-stage ring");
    check(&mixed_rlc(), "mixed RLC");
}

#[test]
fn accuracy_modes_change_iterations_and_residual() {
    let clamp = diode_clamp();
    let liberal = clamp
        .fastspice_operating_point_with_accuracy(AccuracyMode::Liberal)
        .unwrap();
    let moderate = clamp
        .fastspice_operating_point_with_accuracy(AccuracyMode::Moderate)
        .unwrap();
    let conservative = clamp
        .fastspice_operating_point_with_accuracy(AccuracyMode::Conservative)
        .unwrap();
    println!(
        "fastspice iterations liberal={} moderate={} conservative={}; residuals liberal={:e} moderate={:e} conservative={:e}",
        liberal.report.iterations,
        moderate.report.iterations,
        conservative.report.iterations,
        liberal.report.max_residual,
        moderate.report.max_residual,
        conservative.report.max_residual
    );
    for (outcome, mode) in [
        (&liberal, AccuracyMode::Liberal),
        (&moderate, AccuracyMode::Moderate),
        (&conservative, AccuracyMode::Conservative),
    ] {
        assert!(outcome.report.converged);
        assert_eq!(outcome.report.accuracy, mode);
        assert_eq!(outcome.report.blocks, 1);
    }
    assert!(liberal.report.iterations <= moderate.report.iterations);
    assert!(moderate.report.iterations <= conservative.report.iterations);
    assert!(liberal.report.iterations < conservative.report.iterations);
    assert!(
        conservative.report.max_residual <= liberal.report.max_residual.max(1e-18),
        "conservative {} vs liberal {}",
        conservative.report.max_residual,
        liberal.report.max_residual
    );

    // The bounded JSON report states the mode and its settings.
    let parsed = parse(&conservative.report.to_json()).unwrap();
    let block = parsed.get("accuracy").expect("accuracy block");
    assert_eq!(
        block.get("mode").and_then(JsonValue::as_str),
        Some("conservative")
    );
    assert_eq!(
        block.get("maxIterations").and_then(JsonValue::as_i64),
        Some(500)
    );
    assert_eq!(parsed.get("converged"), Some(&JsonValue::Bool(true)));
}

#[test]
fn lu_reuse_is_counted_only_for_identical_blocks() {
    let identical = two_inverters(1.0, 1.0);
    let outcome = identical.fastspice_operating_point().unwrap();
    assert!(
        outcome.report.reused_block_solves > 0,
        "identical blocks reuse a representative factorisation"
    );
    assert_eq!(outcome.report.repeated_instances, 2);
    assert_eq!(outcome.report.unique_fingerprints, 1);

    let different = two_inverters(1.0, 2.0);
    let outcome = different.fastspice_operating_point().unwrap();
    assert_eq!(outcome.report.reused_block_solves, 0);
    assert_eq!(outcome.report.repeated_instances, 0);
}

#[test]
fn report_json_is_bounded_and_deterministic() {
    let circuit = two_inverters(1.0, 1.0);
    let first = circuit.fastspice_operating_point().unwrap();
    let second = circuit.fastspice_operating_point().unwrap();
    assert_eq!(first.report.to_json(), second.report.to_json());

    let parsed = parse(&first.report.to_json()).unwrap();
    assert_eq!(parsed.get("blocks").and_then(JsonValue::as_i64), Some(2));
    assert_eq!(parsed.get("crossNets").and_then(JsonValue::as_i64), Some(1));
    assert_eq!(
        parsed.get("uniqueFingerprints").and_then(JsonValue::as_i64),
        Some(1)
    );
    assert_eq!(
        parsed.get("repeatedInstances").and_then(JsonValue::as_i64),
        Some(2)
    );
    assert!(
        parsed
            .get("maxResidual")
            .and_then(JsonValue::as_f64)
            .is_some()
    );
    assert_eq!(
        parsed.get("blockSummariesTruncated"),
        Some(&JsonValue::Bool(false))
    );
    let summaries = parsed
        .get("blockSummaries")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(summaries.len(), 2);
    for summary in summaries {
        // Fingerprints are truncated so the report stays bounded.
        let fingerprint = summary
            .get("fingerprint")
            .and_then(JsonValue::as_str)
            .unwrap();
        assert!(fingerprint.chars().count() <= 51, "{fingerprint}");
    }
}

#[test]
fn block_summaries_are_capped_at_sixteen() {
    let mut circuit = Circuit::new();
    for index in 0..20 {
        add_inverter(&mut circuit, &format!("{index}"), 1.0, 0.9);
    }
    let outcome = circuit.fastspice_operating_point().unwrap();
    assert_eq!(outcome.report.blocks, 20);
    assert_eq!(outcome.report.block_summaries.len(), MAX_REPORT_BLOCKS);
    assert!(outcome.report.block_summaries_truncated);
    assert_eq!(outcome.report.block_summaries[0].index, 0);
    assert_eq!(outcome.report.block_summaries[15].index, 15);
    assert_eq!(outcome.report.unique_fingerprints, 1);
    assert_eq!(outcome.report.repeated_instances, 20);

    let parsed = parse(&outcome.report.to_json()).unwrap();
    let summaries = parsed
        .get("blockSummaries")
        .and_then(JsonValue::as_array)
        .unwrap();
    assert_eq!(summaries.len(), MAX_REPORT_BLOCKS);
    assert_eq!(
        parsed.get("blockSummariesTruncated"),
        Some(&JsonValue::Bool(true))
    );
}
