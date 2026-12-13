//! EM/IR parity checks: the exact I*R drop of one resistor and KCL at the
//! interior nodes of a three-resistor ladder.

use std::collections::BTreeMap;

use crate::Check;
use crate::checks::guard;
use icstudio_pex::{
    EmirAnchor, EmirInjection, EmirNetwork, EmirNode, EmirOptions, EmirResistor, EmirStack,
    solve_emir,
};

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

/// One milliampere through 100 ohm is exactly 0.1 V.
pub fn exact_ir_drop() -> Check {
    const ENGINE: &str = "emir";
    const NAME: &str = "exact_ir_drop";
    guard(ENGINE, NAME, || {
        let network = network(vec![node(0, 0), node(10, 0)], vec![resistor(0, 1, 100.0)]);
        let result = solve_emir(
            &network,
            &stack(),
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
        .map_err(|error| error.0)?;
        Ok(Check::absolute(
            ENGINE,
            NAME,
            0.1,
            result.max_ir_drop_v,
            1e-12,
            "1 mA through 100 ohm from a 1 V anchor",
        ))
    })
}

/// The sum of branch currents at every interior ladder node is zero.
pub fn kcl_at_interior_nodes() -> Check {
    const ENGINE: &str = "emir";
    const NAME: &str = "kcl_at_interior_nodes";
    guard(ENGINE, NAME, || {
        let network = network(
            vec![node(0, 0), node(10, 0), node(20, 0), node(30, 0)],
            vec![
                resistor(0, 1, 10.0),
                resistor(1, 2, 20.0),
                resistor(2, 3, 30.0),
            ],
        );
        let result = solve_emir(
            &network,
            &stack(),
            "PWR",
            &[EmirAnchor {
                node: 0,
                voltage_v: 1.0,
            }],
            &[EmirInjection {
                node: 3,
                current_a: 1e-3,
            }],
            &EmirOptions::default(),
        )
        .map_err(|error| error.0)?;
        let mut worst = 0.0f64;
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
            worst = worst.max(balance.abs());
        }
        Ok(Check::absolute(
            ENGINE,
            NAME,
            0.0,
            worst,
            1e-12,
            "largest KCL residual at the two interior nodes of a 10/20/30 ohm ladder",
        ))
    })
}
