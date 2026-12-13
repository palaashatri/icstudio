//! Structural diode device (`primitive:diode`, designator `D`): master
//! parsing, terminal-count validation, durable codec round-trip, the
//! PDK kind mapping, and netlisting (including the `area` parameter the
//! spice binder scales the saturation current by).

use std::collections::BTreeMap;

use icstudio_netlist::{DeviceKind, SpiceWriter};
use icstudio_pdk::PrimitiveDeviceKind;
use icstudio_schematic::{
    Instance, Master, Schematic, SchematicCodec, netlist, schematic_kind_for_primitive_device,
};

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

#[test]
fn master_parses_diode() {
    let master = Master::parse("primitive:diode").unwrap();
    assert_eq!(master, Master::Primitive(DeviceKind::Diode));
    assert_eq!(master.text(), "primitive:diode");
    assert_eq!(master.name(), "diode");
    assert_eq!(Master::parse(&master.text()).unwrap(), master);
}

#[test]
fn diode_requires_exactly_two_terminals() {
    let ok = Instance::primitive("D1", DeviceKind::Diode, nets(&["out", "0"]), "dmod").unwrap();
    ok.validate().unwrap();

    for terminals in [&["out"][..], &["out", "0", "extra"][..]] {
        let error =
            Instance::primitive("D1", DeviceKind::Diode, nets(terminals), "dmod").unwrap_err();
        assert!(
            error.0.contains("requires 2 terminals"),
            "terminals {terminals:?}: {error}"
        );
    }
}

#[test]
fn diode_device_maps_to_the_schematic_diode_kind() {
    assert_eq!(
        schematic_kind_for_primitive_device(PrimitiveDeviceKind::Diode),
        Some(DeviceKind::Diode)
    );
}

/// Diode (with an `area` parameter) from a driven node to ground.
fn driven_cell() -> Schematic {
    let diode = Instance::primitive("D1", DeviceKind::Diode, nets(&["out", "0"]), "dmod")
        .unwrap()
        .with_parameter("area", "2")
        .unwrap();
    Schematic::new("driven")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(
            Instance::primitive("ISRC", DeviceKind::CurrentSource, nets(&["out", "0"]), "1m")
                .unwrap(),
        )
        .unwrap()
        .with_instance(diode)
        .unwrap()
}

#[test]
fn netlister_emits_the_diode_line() {
    let flattened = netlist(&driven_cell(), &BTreeMap::new()).unwrap();
    let circuit = flattened.circuits().get("driven").unwrap();
    let diode = circuit.instances().get("D_D1").unwrap();
    assert_eq!(diode.kind, DeviceKind::Diode);
    assert_eq!(diode.terminals, ["out", "0"]);
    assert_eq!(diode.model_or_value, "dmod");
    assert_eq!(diode.parameters.get("area").map(String::as_str), Some("2"));
    let text = SpiceWriter::canonical_text(&flattened).unwrap();
    assert!(
        text.contains("D_D1 out 0 dmod area=2 ; kind=diode"),
        "{text}"
    );
}

#[test]
fn codec_round_trips_a_diode_instance() {
    let cell = driven_cell();
    let text = SchematicCodec::serialize(&cell).unwrap();
    assert!(
        text.contains("instance\tD1\tprimitive:diode\tout,0\tdmod\tarea=2\n"),
        "{text}"
    );
    assert_eq!(SchematicCodec::deserialize(&text).unwrap(), cell);
}
