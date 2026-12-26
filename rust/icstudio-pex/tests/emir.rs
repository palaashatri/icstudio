//! Analytic EM/IR tests over the public `icstudio-pex` surface: exact IR drop
//! of one resistor, KCL at interior nodes, parallel current splitting, a
//! three-resistor ladder, current density, seeded electromigration
//! violations, Black's lifetime, stack validation, and layout extraction.

use std::collections::BTreeMap;

use icstudio_pex::{
    BOLTZMANN_EV_PER_K, EmirAnchor, EmirInjection, EmirNetwork, EmirNode, EmirOptions,
    EmirResistor, EmirSolver, EmirStack, LoadCurrent, black_mttf, extract_emir_network, solve_emir,
};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};

fn node(x: i64, y: i64) -> EmirNode {
    EmirNode {
        x,
        y,
        cell_path: "TOP".to_string(),
    }
}

fn resistor(from: usize, to: usize, resistance_ohm: f64) -> EmirResistor {
    EmirResistor {
        from,
        to,
        resistance_ohm,
        width_m: 1e-6,
    }
}

fn network(nodes: Vec<EmirNode>, resistors: Vec<EmirResistor>) -> EmirNetwork {
    let nets = vec!["PWR".to_string(); nodes.len()];
    EmirNetwork {
        nets,
        nodes,
        resistors,
    }
}

fn stack() -> EmirStack {
    let mut sheet = BTreeMap::new();
    sheet.insert((1, 0), 0.1);
    EmirStack::new(sheet, 0.5e-6, 1e10).unwrap()
}

fn solve(
    network: &EmirNetwork,
    anchors: &[EmirAnchor],
    injections: &[EmirInjection],
) -> icstudio_pex::EmirResult {
    solve_emir(
        network,
        &stack(),
        "PWR",
        anchors,
        injections,
        &EmirOptions::default(),
    )
    .unwrap()
}

fn rect(min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> Rect {
    Rect::new(min_x, min_y, max_x, max_y).unwrap()
}

fn shape(layer: u16, rect: Rect) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(rect),
    }
}

fn layout(name: &str, shapes: Vec<LayoutShape>) -> Layout {
    let cell = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
    };
    let mut cells = BTreeMap::new();
    cells.insert("TOP".to_string(), cell);
    Layout {
        name: name.to_string(),
        dbu_in_meters: 1e-6,
        top: "TOP".to_string(),
        cells,
    }
}

#[test]
fn single_resistor_ir_drop_is_exactly_i_times_r() {
    let network = network(vec![node(0, 0), node(10, 0)], vec![resistor(0, 1, 100.0)]);
    let result = solve(
        &network,
        &[EmirAnchor {
            node: 0,
            voltage_v: 1.0,
        }],
        &[EmirInjection {
            node: 1,
            current_a: 1e-3,
        }],
    );
    // I = 1 mA through 100 ohm: 0.1 V.
    assert!((result.nodes[1].voltage - 0.9).abs() < 1e-12);
    assert!((result.max_ir_drop_v - 0.1).abs() < 1e-12);
    assert!((result.branches[0].current_a - 1e-3).abs() < 1e-12);
    assert_eq!(result.branches[0].from, 0);
    assert_eq!(result.branches[0].to, 1);
    // Power is I^2 R = (1 mA)^2 * 100 ohm.
    assert!(
        (result.power_dissipated_w / 1e-4 - 1.0).abs() < 1e-6,
        "power {}",
        result.power_dissipated_w
    );
    assert_eq!(result.nodes.len(), 2);
    assert_eq!(result.branches.len(), 1);
}

#[test]
fn kcl_holds_at_every_interior_node() {
    // 0 --10-- 1 --20-- 2 --30-- 3, pad at 0, load at 3.
    let network = network(
        vec![node(0, 0), node(10, 0), node(20, 0), node(30, 0)],
        vec![
            resistor(0, 1, 10.0),
            resistor(1, 2, 20.0),
            resistor(2, 3, 30.0),
        ],
    );
    let load = 1e-3;
    let result = solve(
        &network,
        &[EmirAnchor {
            node: 0,
            voltage_v: 1.0,
        }],
        &[EmirInjection {
            node: 3,
            current_a: load,
        }],
    );
    for interior in 1..3 {
        let mut balance = 0.0;
        for branch in &result.branches {
            if branch.from == interior {
                balance += branch.current_a;
            }
            if branch.to == interior {
                balance -= branch.current_a;
            }
        }
        assert!(balance.abs() < 1e-12, "node {interior}: {balance}");
    }
}

#[test]
fn parallel_branches_split_current_by_conductance() {
    let network = network(
        vec![node(0, 0), node(10, 0)],
        vec![resistor(0, 1, 100.0), resistor(0, 1, 200.0)],
    );
    let result = solve(
        &network,
        &[EmirAnchor {
            node: 0,
            voltage_v: 1.0,
        }],
        &[EmirInjection {
            node: 1,
            current_a: 3e-3,
        }],
    );
    // G = 0.015 S, so V1 = 1 - 3e-3 / 0.015 = 0.8 V and the currents are
    // 2 mA and 1 mA: the ratio is the conductance ratio 2.
    assert!((result.nodes[1].voltage - 0.8).abs() < 1e-12);
    let first = result.branches[0].current_a;
    let second = result.branches[1].current_a;
    assert!((first - 2e-3).abs() < 1e-12);
    assert!((second - 1e-3).abs() < 1e-12);
    assert!((first / second - 2.0).abs() < 1e-12);
    // The total current equals the load.
    assert!((first + second - 3e-3).abs() < 1e-12);
}

#[test]
fn three_resistor_ladder_matches_closed_form() {
    let network = network(
        vec![node(0, 0), node(10, 0), node(20, 0), node(30, 0)],
        vec![
            resistor(0, 1, 10.0),
            resistor(1, 2, 20.0),
            resistor(2, 3, 30.0),
        ],
    );
    let current = 2e-3;
    let result = solve(
        &network,
        &[EmirAnchor {
            node: 0,
            voltage_v: 1.0,
        }],
        &[EmirInjection {
            node: 3,
            current_a: current,
        }],
    );
    // Every resistor carries the same current: v_k = 1 - I * sum(R_0..k).
    let expected = [
        1.0,
        1.0 - current * 10.0,
        1.0 - current * 30.0,
        1.0 - current * 60.0,
    ];
    for (node, expected) in result.nodes.iter().zip(expected) {
        assert!((node.voltage - expected).abs() < 1e-12, "{node:?}");
    }
    assert!((result.max_ir_drop_v - 0.12).abs() < 1e-12);
}

#[test]
fn current_density_uses_the_conductor_cross_section() {
    let network = network(vec![node(0, 0), node(10, 0)], vec![resistor(0, 1, 1.0)]);
    let result = solve(
        &network,
        &[EmirAnchor {
            node: 0,
            voltage_v: 1.0,
        }],
        &[EmirInjection {
            node: 1,
            current_a: 1e-3,
        }],
    );
    // J = I / (width * thickness) = 1e-3 / (1e-6 * 0.5e-6) = 2e9 A/m^2.
    let branch = &result.branches[0];
    assert!(
        (branch.current_density_a_per_m2 / 2e9 - 1.0).abs() < 1e-8,
        "{}",
        branch.current_density_a_per_m2
    );
    assert!((branch.em_ratio - 0.2).abs() < 1e-8);
    assert!(result.worst_em_ratio < 1.0);
}

#[test]
fn seeded_em_violation_is_detected_and_worst_ratio_is_reported() {
    let mut stack = stack();
    stack.current_density_limit_a_per_m2 = 1e9;
    let network = network(vec![node(0, 0), node(10, 0)], vec![resistor(0, 1, 1.0)]);
    let result = solve_emir(
        &network,
        &stack,
        "PWR",
        &[EmirAnchor {
            node: 0,
            voltage_v: 1.0,
        }],
        &[EmirInjection {
            node: 1,
            current_a: 1e-3,
        }],
        &EmirOptions::default(),
    )
    .unwrap();
    // J = 2e9 A/m^2 against a 1e9 limit: ratio 2, a violation.
    assert!((result.branches[0].em_ratio - 2.0).abs() < 1e-9);
    assert!((result.worst_em_ratio - 2.0).abs() < 1e-9);
    assert!(result.worst_em_ratio > 1.0);
}

#[test]
fn black_mttf_matches_the_formula_and_is_monotonic() {
    let mut stack = stack();
    stack.black_n = 2.0;
    stack.black_activation_ev = 0.7;
    stack.temperature_k = 300.0;
    stack.black_coefficient = 1e-5;

    let density: f64 = 1e10;
    // Hand-computed from the documented formula with each constant written
    // out: MTTF = A * J^-n * exp(Ea / (k T)), in hours.
    let expected = 1e-5 * density.powf(-2.0) * (0.7 / (BOLTZMANN_EV_PER_K * 300.0)).exp();
    let mttf = black_mttf(&stack, density).unwrap();
    assert!((mttf - expected).abs() <= 1e-12 * expected.abs());

    // More current density or a hotter wire is shorter-lived.
    let denser = black_mttf(&stack, 2.0 * density).unwrap();
    assert!(denser < mttf);
    let mut hotter = stack.clone();
    hotter.temperature_k = 350.0;
    assert!(black_mttf(&hotter, density).unwrap() < mttf);
    // The exponent n = 2 halves the lifetime when the density doubles.
    assert!((denser / mttf - 0.25).abs() < 1e-12);

    // Invalid densities are rejected.
    assert!(black_mttf(&stack, 0.0).is_err());
    assert!(black_mttf(&stack, -1.0).is_err());
    assert!(black_mttf(&stack, f64::NAN).is_err());
}

#[test]
fn invalid_stacks_are_rejected() {
    let base = stack();
    assert!(base.validate().is_ok());

    let mut invalid = base.clone();
    invalid.sheet_resistance_ohm_per_square.clear();
    assert!(invalid.validate().is_err());

    let mut invalid = base.clone();
    invalid.sheet_resistance_ohm_per_square.insert((1, 0), -0.1);
    assert!(invalid.validate().is_err());

    let mut invalid = base.clone();
    invalid
        .sheet_resistance_ohm_per_square
        .insert((2, 0), f64::NAN);
    assert!(invalid.validate().is_err());

    let mut invalid = base.clone();
    invalid.metal_thickness_m = 0.0;
    assert!(invalid.validate().is_err());

    let mut invalid = base.clone();
    invalid.current_density_limit_a_per_m2 = -1.0;
    assert!(invalid.validate().is_err());

    let mut invalid = base.clone();
    invalid.supply_voltage_v = -1.0;
    assert!(invalid.validate().is_err());

    let mut invalid = base.clone();
    invalid.temperature_k = 0.0;
    assert!(invalid.validate().is_err());

    let mut invalid = base.clone();
    invalid.black_n = 0.0;
    assert!(invalid.validate().is_err());

    let mut invalid = base.clone();
    invalid.black_activation_ev = -0.7;
    assert!(invalid.validate().is_err());

    let mut invalid = base;
    invalid.black_coefficient = f64::INFINITY;
    assert!(invalid.validate().is_err());

    // A stack with no layers cannot be constructed either.
    assert!(EmirStack::new(BTreeMap::new(), 0.5e-6, 1e10).is_err());
}

#[test]
fn layout_extraction_builds_series_chains() {
    let layout = layout(
        "chain",
        vec![shape(1, rect(0, 0, 10, 1)), shape(1, rect(10, 0, 20, 1))],
    );
    let network = extract_emir_network(&layout, &stack()).unwrap();
    assert_eq!(network.net_names(), vec!["N$0".to_string()]);
    // Two shapes with their shared interface merged: three nodes.
    assert_eq!(network.nodes.len(), 3);
    assert_eq!(network.resistors.len(), 2);
    // Each shape is 10 x 1 squares: R = 0.1 * 10 / 1 = 1 ohm.
    for resistor in &network.resistors {
        assert!((resistor.resistance_ohm - 1.0).abs() < 1e-12);
        assert!((resistor.width_m - 1e-6).abs() < 1e-18);
    }
    // The right terminal of the first shape is the left terminal of the
    // second: a series chain.
    assert_eq!(network.resistors[0].to, network.resistors[1].from);
    assert_eq!(network.resistors[0].from, 0);
    assert_eq!(network.resistors[1].to, 2);
}

#[test]
fn solver_drives_one_pad_and_one_load() {
    let layout = layout("bar", vec![shape(1, rect(0, 0, 10, 1))]);
    let mut solver = EmirSolver::new(stack());
    solver.supply_nets = vec!["N$0".to_string()];
    solver.loads = vec![LoadCurrent {
        net: "N$0".to_string(),
        current_a: 1e-3,
    }];
    let results = solver.solve(&layout).unwrap();
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result.net, "N$0");
    // Pad at the first node, load at the last: I * R = 1 mA * 1 ohm.
    assert!((result.max_ir_drop_v - 1e-3).abs() < 1e-8);
    assert_eq!(result.nodes.len(), 2);
    assert!(result.residual <= EmirOptions::default().tolerance);
    // The full JSON carries every node and branch.
    let json = result.to_json();
    assert!(json.contains("\"net\":\"N$0\""));
    assert!(json.contains("\"branches\":[{\"from\":0,\"to\":1"));
}
