//! Structural current-source device (`primitive:current_source`, designator
//! `I`): master parsing, terminal-count validation, durable codec
//! round-trip, and netlisting (including the `waveform` parameter, which a
//! schematic current source carries exactly like a voltage source).

use std::collections::BTreeMap;

use icstudio_netlist::{DeviceKind, SpiceWriter};
use icstudio_schematic::{Instance, Master, Schematic, SchematicCodec, netlist};

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[test]
fn master_parses_current_source() {
    let master = Master::parse("primitive:current_source").unwrap();
    assert_eq!(master, Master::Primitive(DeviceKind::CurrentSource));
    assert_eq!(master.text(), "primitive:current_source");
    assert_eq!(master.name(), "current_source");
    assert_eq!(Master::parse(&master.text()).unwrap(), master);
}

#[test]
fn current_source_requires_exactly_two_terminals() {
    let ok =
        Instance::primitive("I1", DeviceKind::CurrentSource, nets(&["out", "0"]), "1m").unwrap();
    ok.validate().unwrap();

    for terminals in [&["out"][..], &["out", "0", "extra"][..]] {
        let error = Instance::primitive("I1", DeviceKind::CurrentSource, nets(terminals), "1m")
            .unwrap_err();
        assert!(
            error.0.contains("requires 2 terminals"),
            "terminals {terminals:?}: {error}"
        );
    }
}

/// Current source (with a `waveform` parameter) into a resistor.
fn driven_cell() -> Schematic {
    let source = Instance::primitive("ISRC", DeviceKind::CurrentSource, nets(&["out", "0"]), "0")
        .unwrap()
        .with_parameter("waveform", "pwl:0,0,1u,1m")
        .unwrap();
    Schematic::new("driven")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(source)
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["out", "0"]), "1k").unwrap(),
        )
        .unwrap()
}

#[test]
fn netlister_emits_the_current_source_line() {
    let flattened = netlist(&driven_cell(), &BTreeMap::new()).unwrap();
    let circuit = flattened.circuits().get("driven").unwrap();
    let source = circuit.instances().get("I_ISRC").unwrap();
    assert_eq!(source.kind, DeviceKind::CurrentSource);
    assert_eq!(source.terminals, ["out", "0"]);
    assert_eq!(source.model_or_value, "0");
    assert_eq!(
        source.parameters.get("waveform").map(String::as_str),
        Some("pwl:0,0,1u,1m")
    );
    let text = SpiceWriter::canonical_text(&flattened).unwrap();
    assert!(
        text.contains("I_ISRC out 0 0 waveform=pwl:0,0,1u,1m ; kind=current_source"),
        "{text}"
    );
}

#[test]
fn codec_round_trips_a_current_source_instance() {
    let cell = driven_cell();
    let text = SchematicCodec::serialize(&cell).unwrap();
    assert!(
        text.contains(
            "instance\tISRC\tprimitive:current_source\tout,0\t0\twaveform=pwl:0,0,1u,1m\n"
        ),
        "{text}"
    );
    assert_eq!(SchematicCodec::deserialize(&text).unwrap(), cell);
}
