//! Composition 3: schematic -> netlist -> simulation.
//!
//! An inverter core subcircuit is bound to the structural device package
//! (`Schematic::bind_package`), instantiated under a top schematic with
//! supplies, flattened by the schematic netlister, bound to the compact model
//! package (`from_netlist_with_model_package`), and solved for its operating
//! point and a DC input sweep.
//!
//! Bounded: the cards are the clean-room demo Level-1 models
//! (`open_demo_level1`), not qualified silicon models, so the assertions are
//! the rails and the switching direction, not device-accurate thresholds.

use std::collections::BTreeMap;

use icstudio_models::DeviceModelPackage;
use icstudio_netlist::SpiceWriter;
use icstudio_pdk::DevicePackage;
use icstudio_schematic::{DeviceKind, Instance, Schematic, netlist};
use icstudio_spice::{Circuit, from_netlist_with_model_package};

const VDD: f64 = 1.8;

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// The inverter core: only primitive MOSFETs, so `bind_package` can resolve
/// every instance against the structural device package.
fn inverter_core() -> Schematic {
    Schematic::new("inv")
        .expect("core name")
        .with_port("in")
        .expect("port in")
        .with_port("out")
        .expect("port out")
        .with_port("vdd")
        .expect("port vdd")
        .with_port("vss")
        .expect("port vss")
        .with_instance(
            Instance::primitive(
                "MP",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vdd", "vdd"]),
                "pmos",
            )
            .expect("PMOS instance"),
        )
        .expect("add MP")
        .with_instance(
            Instance::primitive(
                "MN",
                DeviceKind::Mosfet,
                nets(&["out", "in", "vss", "vss"]),
                "nmos",
            )
            .expect("NMOS instance"),
        )
        .expect("add MN")
}

/// The top schematic: supplies plus one subcircuit instance.
fn inverter_top() -> Schematic {
    Schematic::new("top")
        .expect("top name")
        .with_instance(
            Instance::primitive("VDD", DeviceKind::VoltageSource, nets(&["vdd", "0"]), "1.8")
                .expect("supply source"),
        )
        .expect("add VDD")
        .with_instance(
            Instance::primitive("VIN", DeviceKind::VoltageSource, nets(&["in", "0"]), "0.9")
                .expect("input source"),
        )
        .expect("add VIN")
        .with_instance(
            Instance::primitive("VSS", DeviceKind::VoltageSource, nets(&["vss", "0"]), "0")
                .expect("ground tie"),
        )
        .expect("add VSS")
        .with_instance(
            Instance::subcircuit("X1", "inv", nets(&["in", "out", "vdd", "vss"]))
                .expect("inverter instance"),
        )
        .expect("add X1")
}

/// Netlists the top schematic through the bound core and binds the Level-1
/// model package.
fn bound_circuit() -> (icstudio_netlist::Netlist, Circuit) {
    let package = DevicePackage::sky130_style();
    let core = inverter_core()
        .bind_package(&package)
        .expect("the inverter core binds to the structural package");
    // `bind_package` merges the package defaults under the instance values.
    assert_eq!(
        core.instances()["MN"]
            .parameters()
            .get("w")
            .map(String::as_str),
        Some("1u")
    );
    assert_eq!(
        core.instances()["MN"]
            .parameters()
            .get("l")
            .map(String::as_str),
        Some("0.15u")
    );
    let library: BTreeMap<String, Schematic> = BTreeMap::from([("inv".to_string(), core)]);

    let flattened = netlist(&inverter_top(), &library).expect("the hierarchy flattens");
    // The netlister emits primitives only, with designator-prefixed names.
    let instances = flattened.circuits()[flattened.top()].instances();
    for name in ["V_VDD", "V_VIN", "M_X1/MP", "M_X1/MN"] {
        assert!(instances.contains_key(name), "missing {name}");
    }
    assert!(
        instances
            .values()
            .all(|instance| instance.kind != icstudio_netlist::DeviceKind::Subcircuit),
        "no X instance may survive flattening"
    );

    // The canonical text renders the flattened netlist. (It appends
    // `; kind=<device>` annotations that the bounded parser does not accept,
    // so it is not re-parsed here; the netlister already round-trips its own
    // text through the parser.)
    let canonical = SpiceWriter::canonical_text(&flattened).expect("canonical text");
    for name in ["V_VDD", "V_VIN", "M_X1/MP", "M_X1/MN"] {
        assert!(canonical.contains(name), "canonical text is missing {name}");
    }
    assert!(canonical.contains(".subckt top"));

    let models = DeviceModelPackage::open_demo_level1();
    let circuit =
        from_netlist_with_model_package(&flattened, &models).expect("the netlist binds to models");
    (flattened, circuit)
}

#[test]
fn an_inverter_switches_between_the_rails() {
    let (_netlist, circuit) = bound_circuit();

    // Operating point at the mid input: a finite, off-rail solution that
    // satisfies Kirchhoff's current law.
    let point = circuit
        .operating_point()
        .expect("the operating point converges");
    assert!((point.voltage("vdd").expect("vdd node") - VDD).abs() < 1e-12);
    let output_at_mid = point.voltage("out").expect("out node");
    assert!(
        output_at_mid > 0.1 && output_at_mid < VDD - 0.1,
        "both devices conduct at mid input, so the output is off both rails: {output_at_mid}"
    );
    let residual = circuit
        .kcl_residual(&point)
        .expect("residual of the operating point");
    let worst = residual
        .iter()
        .fold(0.0f64, |worst, value| worst.max(value.abs()));
    assert!(worst < 1e-6, "KCL residual {worst} A");

    // DC sweep of the input source: the output walks from VDD to ground.
    let sweep = circuit
        .dc_sweep("V_VIN", 0.0, VDD, 0.05)
        .expect("the DC sweep converges");
    assert_eq!(sweep.len(), 37);
    let input = |index: usize| sweep[index].0;
    let output = |index: usize| sweep[index].1.voltage("out").expect("out node");

    assert!(output(0) > VDD - 0.01, "low input rail: {}", output(0));
    assert!(
        output(sweep.len() - 1) < 0.01,
        "high input rail: {}",
        output(sweep.len() - 1)
    );
    for index in 1..sweep.len() {
        assert!(
            output(index) <= output(index - 1) + 1e-9,
            "the transfer curve must be monotone: {} -> {}",
            output(index - 1),
            output(index)
        );
    }

    // The switching threshold sits between the rails, and the transition is
    // steep: 0.2 V of input (two 0.05 V steps either side) moves the output by
    // more than 0.5 V around the crossing point.
    let crossing = (0..sweep.len())
        .find(|index| output(*index) < VDD / 2.0)
        .expect("the output crosses mid-supply");
    assert!(
        input(crossing) > 0.5 && input(crossing) < 1.2,
        "switching input {} V",
        input(crossing)
    );
    let before = crossing.saturating_sub(2);
    let after = (crossing + 2).min(sweep.len() - 1);
    assert!(
        output(before) - output(after) > 0.5,
        "gain around the crossing: {} -> {}",
        output(before),
        output(after)
    );

    // The swept source actually drives its node at every point.
    for (value, solution) in &sweep {
        let driven = solution.voltage("in").expect("in node");
        assert!((driven - value).abs() < 1e-12, "{driven} != {value}");
    }

    // The operating point and the sweep agree on the same bias.
    let middle = sweep
        .iter()
        .find(|(value, _)| (*value - 0.9).abs() < 1e-12)
        .expect("the sweep contains 0.9 V");
    let swept = middle.1.voltage("out").expect("out node");
    assert!(
        (swept - output_at_mid).abs() < 1e-6,
        "op {output_at_mid} V vs sweep {swept} V at 0.9 V input"
    );
}
