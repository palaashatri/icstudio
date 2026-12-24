//! End-to-end post-layout loop (issue #20): layout -> PEX extraction ->
//! back-annotation -> native SPICE simulation, including a transient that
//! sees the extracted parasitics.

use std::collections::BTreeMap;

use icstudio_models::DeviceModelPackage;
use icstudio_netlist::{Netlist, SpiceParser};
use icstudio_pex::{PexRuleDeck, back_annotate, extract};
use icstudio_project::{Geometry, Layout, LayoutCell, LayoutShape, Rect};
use icstudio_spice::{
    AccuracyMode, Analysis, Element, Waveform, from_netlist_with_model_package,
    run_netlist_simulation,
};

const METAL: u16 = 1;
const LABEL_IN: u16 = 10;
const LABEL_OUT: u16 = 11;

fn shape(layer: u16, min_x: i64, min_y: i64, max_x: i64, max_y: i64) -> LayoutShape {
    LayoutShape {
        layer,
        datatype: 0,
        geometry: Geometry::Rectangle(Rect::new(min_x, min_y, max_x, max_y).unwrap()),
    }
}

fn layout(shapes: Vec<LayoutShape>) -> Layout {
    let top = LayoutCell {
        labels: Vec::new(),
        name: "TOP".to_string(),
        shapes,
        instances: Vec::new(),
    };
    Layout {
        name: "post_layout".to_string(),
        dbu_in_meters: 1e-6,
        top: "TOP".to_string(),
        cells: BTreeMap::from([("TOP".to_string(), top)]),
    }
}

fn deck() -> PexRuleDeck {
    PexRuleDeck::compile(&format!(
        "ICSTUDIO_PEX\t1\n\
conductor\tM1\t{METAL}\t0\t0.1\t1.0\n\
label\tin\t{LABEL_IN}\t0\n\
label\tout\t{LABEL_OUT}\t0\n"
    ))
    .unwrap()
}

/// A netlist with a driver, a load and a floating RC on `out`.
const TESTBENCH: &str = "ICStudio post-layout testbench\n.subckt top in out\n\
V1 in 0 1.8\nR1 in out 1k\nC1 out 0 1p\n.ends top\n";

fn testbench() -> Netlist {
    SpiceParser::parse(TESTBENCH).unwrap()
}

/// Extracts the parasitics of a two-net layout and back-annotates them.
fn annotated() -> Netlist {
    let layout = layout(vec![
        // Two 10x1 um wires, each labelled.
        shape(METAL, 0, 0, 10, 1),
        shape(LABEL_IN, 0, 0, 1, 1),
        shape(METAL, 20, 0, 30, 1),
        shape(LABEL_OUT, 20, 0, 21, 1),
    ]);
    let parasitics = extract(&layout, &deck()).unwrap();
    assert_eq!(parasitics.nets.len(), 2, "{parasitics:?}");
    assert!(
        parasitics.nets.iter().any(|net| net.net == "in"),
        "{parasitics:?}"
    );
    assert!(
        parasitics.nets.iter().any(|net| net.net == "out"),
        "{parasitics:?}"
    );
    back_annotate(&testbench(), &parasitics).unwrap()
}

fn temporary_root() -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!("icstudio-post-layout-{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    path
}

#[test]
fn a_back_annotated_netlist_runs_through_the_shared_summary() {
    // `run_netlist_simulation` is the product-level entry the CLI/MCP call:
    // it builds the same manifest and summary as a stored-schematic run.
    let summary = run_netlist_simulation(
        &temporary_root(),
        &annotated(),
        "post_layout",
        &DeviceModelPackage::open_demo_level1(),
        &Analysis::Op,
        AccuracyMode::Moderate,
        false,
    )
    .unwrap();
    let voltages: BTreeMap<&str, f64> = summary
        .node_voltages()
        .iter()
        .map(|(node, value)| (node.as_str(), *value))
        .collect();
    // The extracted nodes exist and the DC path through the parasitics
    // passes the 1.8 V driver to them.
    assert!(voltages.contains_key("in#par"), "{voltages:?}");
    assert!(voltages.contains_key("out#par"), "{voltages:?}");
    assert!((voltages["out#par"] - 1.8).abs() < 1e-6, "{voltages:?}");
}

#[test]
fn the_extracted_parasitics_delay_the_transient() {
    let netlist = annotated();
    let models = DeviceModelPackage::open_demo_level1();
    let mut circuit = from_netlist_with_model_package(&netlist, &models).unwrap();
    // Drive a 0 -> 1.8 V edge through the extracted RC network.
    for element in circuit.elements_mut() {
        if let Element::VoltageSource {
            name, waveform, dc, ..
        } = element
            && name == "V1"
        {
            *dc = 0.0;
            *waveform = Some(Waveform::Pulse {
                initial: 0.0,
                pulsed: 1.8,
                delay: 0.0,
                rise: 1e-9,
                fall: 1e-9,
                width: 1e-6,
                period: 2e-6,
            });
        }
    }
    let waveforms = circuit.transient(1e-11, 1e-7).unwrap();
    let out = &waveforms.traces["out#par"];
    let early = out[10];
    let final_value = *out.last().unwrap();
    assert!(early < 0.1, "out#par should start near 0: {early}");
    assert!(
        final_value > 1.0,
        "out#par should charge through the parasitics: {final_value}"
    );
    // RC settling: at 1 ns it is still well below the final value.
    assert!(
        out[100] < 0.5 * final_value,
        "no parasitic delay: {} vs {final_value}",
        out[100]
    );
}
