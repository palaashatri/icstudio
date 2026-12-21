//! Back-annotation tests: parasitic devices are inserted into a structural
//! netlist, original devices move to the extracted node, and the result
//! parses cleanly.

use icstudio_netlist::{DeviceKind, Netlist, SpiceParser, SpiceWriter};
use icstudio_pex::{NetParasitic, PexResult, back_annotate};

const INVERTER: &str = "CMOS inverter\n.subckt inv in out vdd vss\n\
M1 out in vdd vdd pmos w=2u l=0.15u\nM2 out in vss vss nmos w=1u l=0.15u\n.ends inv\n";

fn inverter() -> Netlist {
    SpiceParser::parse(INVERTER).unwrap()
}

fn net(name: &str, resistance: f64, ground: f64, coupling: &[(&str, f64)]) -> NetParasitic {
    NetParasitic {
        net: name.to_string(),
        resistance,
        ground_capacitance: ground,
        coupling: coupling
            .iter()
            .map(|(other, value)| (other.to_string(), *value))
            .collect(),
        shapes: 1,
    }
}

fn result(nets: Vec<NetParasitic>) -> PexResult {
    PexResult {
        layout: "inv_layout".to_string(),
        nets,
        conflicts: Vec::new(),
    }
}

#[test]
fn the_back_annotated_inverter_contains_the_parasitic_devices() {
    let parasitics = result(vec![
        net("in", 1.0, 3.0, &[("out", 1.5)]),
        net("out", 2.0, 5.0, &[("in", 1.5)]),
        net("vdd", 0.0, 0.0, &[]),
    ]);
    let annotated = back_annotate(&inverter(), &parasitics).unwrap();

    // The top circuit survives with its ports.
    assert_eq!(annotated.top(), "inv");
    assert_eq!(annotated.title(), "CMOS inverter");
    let circuit = annotated.circuits().get("inv").unwrap();
    assert_eq!(circuit.ports(), ["in", "out", "vdd", "vss"]);

    // Original devices moved to the extracted nodes...
    let m1 = circuit.instances().get("M1").unwrap();
    assert_eq!(m1.terminals, ["out#par", "in#par", "vdd", "vdd"]);
    let m2 = circuit.instances().get("M2").unwrap();
    assert_eq!(m2.terminals, ["out#par", "in#par", "vss", "vss"]);

    // ...with one series resistor, one ground capacitor, and one mutual
    // capacitor per extracted net.
    let r = circuit.instances().get("Rpar_out").unwrap();
    assert_eq!(r.kind, DeviceKind::Resistor);
    assert_eq!(r.terminals, ["out", "out#par"]);
    assert_eq!(r.model_or_value, "2");
    let c = circuit.instances().get("Cgnd_out").unwrap();
    assert_eq!(c.kind, DeviceKind::Capacitor);
    assert_eq!(c.terminals, ["out#par", "0"]);
    assert_eq!(c.model_or_value, "5f");
    let cc = circuit.instances().get("Ccc_in_out").unwrap();
    assert_eq!(cc.terminals, ["in#par", "out#par"]);
    assert_eq!(cc.model_or_value, "1.5f");
    assert!(circuit.instances().contains_key("Rpar_in"));
    assert!(circuit.instances().contains_key("Cgnd_in"));
    // The zero-parasitic vdd net is untouched.
    assert!(!circuit.instances().contains_key("Rpar_vdd"));
    assert!(!circuit.instances().contains_key("Cgnd_vdd"));

    // The canonical text renders the parasitic devices in stable order.
    let text = SpiceWriter::canonical_text(&annotated).unwrap();
    assert!(text.contains("Rpar_in in in#par 1"), "{text}");
    assert!(text.contains("Rpar_out out out#par 2"), "{text}");
    assert!(text.contains("Cgnd_out out#par 0 5"), "{text}");
    assert!(text.contains("Ccc_in_out in#par out#par 1.5"), "{text}");
}

#[test]
fn a_zero_parasitic_net_leaves_the_netlist_unchanged() {
    let parasitics = result(vec![net("out", 0.0, 0.0, &[])]);
    let annotated = back_annotate(&inverter(), &parasitics).unwrap();
    assert_eq!(
        SpiceWriter::canonical_text(&annotated).unwrap(),
        SpiceWriter::canonical_text(&inverter()).unwrap()
    );
}

#[test]
fn a_net_absent_from_the_netlist_is_skipped() {
    let parasitics = result(vec![net("ghost", 9.0, 9.0, &[])]);
    let annotated = back_annotate(&inverter(), &parasitics).unwrap();
    assert_eq!(
        SpiceWriter::canonical_text(&annotated).unwrap(),
        SpiceWriter::canonical_text(&inverter()).unwrap()
    );
}

#[test]
fn coupling_requires_both_nets_in_the_same_circuit() {
    let parasitics = result(vec![net("out", 0.0, 1.0, &[("ghost", 2.0)])]);
    let annotated = back_annotate(&inverter(), &parasitics).unwrap();
    let circuit = annotated.circuits().get("inv").unwrap();
    assert!(
        !circuit
            .instances()
            .keys()
            .any(|name| name.starts_with("Ccc_"))
    );
    // A zero-resistance net attaches its capacitance to the original net.
    let c = circuit.instances().get("Cgnd_out").unwrap();
    assert_eq!(c.terminals, ["out", "0"]);
}

#[test]
fn generated_device_names_do_not_collide() {
    let parasitics = result(vec![net("out", 1.0, 1.0, &[])]);
    // An existing instance already named Rpar_out.
    let netlist =
        SpiceParser::parse("title\n.subckt inv out\nRpar_out out 0 1\n.ends inv\n").unwrap();
    let annotated = back_annotate(&netlist, &parasitics).unwrap();
    let circuit = annotated.circuits().get("inv").unwrap();
    assert!(circuit.instances().contains_key("Rpar_out"));
    assert!(circuit.instances().contains_key("Rpar_out_2"));
}

#[test]
fn multiple_circuits_are_annotated_independently() {
    let netlist = SpiceParser::parse(
        "title\n.subckt top a b\nX1 a b cell\n.ends top\n\
.subckt cell a b\nR1 a b 1k\n.ends cell\n",
    )
    .unwrap();
    let parasitics = result(vec![net("a", 1.0, 1.0, &[])]);
    let annotated = back_annotate(&netlist, &parasitics).unwrap();
    for name in ["top", "cell"] {
        let circuit = annotated.circuits().get(name).unwrap();
        assert!(circuit.instances().contains_key("Rpar_a"), "{name}");
        assert!(circuit.instances().contains_key("Cgnd_a"), "{name}");
    }
}

#[test]
fn an_over_long_extracted_name_is_rejected() {
    let long = "n".repeat(125);
    let netlist = SpiceParser::parse(&format!(
        "title\n.subckt inv {long}\nR1 {long} 0 1\n.ends inv\n"
    ))
    .unwrap();
    let parasitics = result(vec![net(&long, 1.0, 0.0, &[])]);
    let error = back_annotate(&netlist, &parasitics).unwrap_err();
    assert!(error.0.contains("128-byte"), "{error}");
}
