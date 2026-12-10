//! Graphical wires, net labels, and instance positions: IR validation,
//! the v1/v2 codec, netlister connectivity, and patch operations.

use std::collections::BTreeMap;

use icstudio_connectivity::Terminal;
use icstudio_netlist::{DeviceKind, SpiceParser, SpiceWriter};
use icstudio_schematic::{
    Instance, MAX_WIRE_VIA_POINTS, NetLabel, Orientation, PatchOp, PinDirection, PinRef, Schematic,
    SchematicCodec, SchematicPatch, Wire, netlist,
};

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn resistor(name: &str, terminals: &[&str], value: &str) -> Instance {
    Instance::primitive(name, DeviceKind::Resistor, nets(terminals), value).unwrap()
}

fn pin(instance: &str, pin: usize) -> PinRef {
    PinRef {
        instance: instance.to_string(),
        pin,
    }
}

/// Two resistors joined only by a wire between two empty terminals.
fn wire_divider() -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("R1", &["in", ""], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["", "out"], "2k"))
        .unwrap()
        .with_wire(Wire {
            from: pin("R1", 1),
            to: pin("R2", 0),
            via: Vec::new(),
        })
        .unwrap()
}

/// A schematic with one position, one wire, and one label.
fn graphical_sample() -> Schematic {
    Schematic::new("sample")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("R1", &["in", "mid"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["out", "0"], "2k"))
        .unwrap()
        .with_position("R1", (100, 50))
        .unwrap()
        .with_wire(Wire {
            from: pin("R1", 1),
            to: pin("R2", 0),
            via: Vec::new(),
        })
        .unwrap()
        .with_label(NetLabel {
            net: "out".to_string(),
            position: (150, 100),
        })
        .unwrap()
}

fn flattened_terminals(
    schematic: &Schematic,
    library: &BTreeMap<String, Schematic>,
    device: &str,
) -> Vec<String> {
    let flattened = netlist(schematic, library).unwrap();
    flattened
        .circuits()
        .get(schematic.name())
        .unwrap()
        .instances()
        .get(device)
        .unwrap()
        .terminals
        .clone()
}

/// The exact v1 bytes of a named-only schematic.
const V1_TEXT: &str = "ICSTUDIO_SCHEMATIC\t1\n\
schematic\ts\t3\n\
port\tin\n\
instance\tR1\tprimitive:resistor\tin,out\t1k\t\n";

#[test]
fn v1_file_round_trips_byte_for_byte() {
    let decoded = SchematicCodec::deserialize(V1_TEXT).unwrap();
    assert!(decoded.positions().is_empty());
    assert!(decoded.wires().is_empty());
    assert!(decoded.labels().is_empty());
    assert_eq!(SchematicCodec::serialize(&decoded).unwrap(), V1_TEXT);

    // Building the same schematic in code emits the identical v1 bytes.
    let built = Schematic::new("s")
        .unwrap()
        .with_revision(3)
        .with_port("in")
        .unwrap()
        .with_instance(resistor("R1", &["in", "out"], "1k"))
        .unwrap();
    assert_eq!(SchematicCodec::serialize(&built).unwrap(), V1_TEXT);
}

#[test]
fn v2_codec_round_trips_positions_wires_and_labels() {
    let schematic = graphical_sample();
    let text = SchematicCodec::serialize(&schematic).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t2\n"), "{text}");
    assert!(text.contains("pos\tR1\t100\t50\n"), "{text}");
    assert!(text.contains("wire\tR1\t1\tR2\t0\n"), "{text}");
    assert!(text.contains("label\tout\t150\t100\n"), "{text}");
    // Graphical records follow the instance records, in pos/wire/label order.
    let pos_at = text.find("pos\t").unwrap();
    let wire_at = text.find("wire\t").unwrap();
    let label_at = text.find("label\t").unwrap();
    assert!(pos_at < wire_at && wire_at < label_at, "{text}");

    let decoded = SchematicCodec::deserialize(&text).unwrap();
    assert_eq!(decoded, schematic);
    assert_eq!(decoded.position("R1"), Some((100, 50)));
    assert_eq!(decoded.wires().len(), 1);
    assert_eq!(decoded.labels(), schematic.labels());
    // Re-serializing the decoded v2 schematic is byte-stable.
    assert_eq!(SchematicCodec::serialize(&decoded).unwrap(), text);
}

#[test]
fn v2_reader_accepts_a_file_without_graphical_records() {
    let v2_text = V1_TEXT.replacen("ICSTUDIO_SCHEMATIC\t1", "ICSTUDIO_SCHEMATIC\t2", 1);
    let decoded = SchematicCodec::deserialize(&v2_text).unwrap();
    // No graphical data, so it re-emits as v1.
    assert_eq!(SchematicCodec::serialize(&decoded).unwrap(), V1_TEXT);
}

#[test]
fn codec_rejects_unknown_versions_records_and_v1_graphical_records() {
    for bad_header in [
        "ICSTUDIO_SCHEMATIC\t3\nschematic\ts\t0\n",
        "ICSTUDIO_SCHEMATIC\tx\n",
    ] {
        let error = SchematicCodec::deserialize(bad_header).unwrap_err();
        assert!(error.0.contains("line 1"), "{error}");
        assert!(error.0.contains("unsupported"), "{error}");
    }
    let unknown = "ICSTUDIO_SCHEMATIC\t2\nschematic\ts\t0\nfrobnicate\tx\n";
    let error = SchematicCodec::deserialize(unknown).unwrap_err();
    assert!(error.0.contains("line 3"), "{error}");
    assert!(error.0.contains("unknown record 'frobnicate'"), "{error}");

    let v1_wire = "ICSTUDIO_SCHEMATIC\t1\nschematic\ts\t0\nwire\tR1\t0\tR2\t0\n";
    let error = SchematicCodec::deserialize(v1_wire).unwrap_err();
    assert!(error.0.contains("line 3"), "{error}");
    assert!(error.0.contains("version 2"), "{error}");

    let bad_pin = "ICSTUDIO_SCHEMATIC\t2\nschematic\ts\t0\nwire\tR1\tx\tR2\t0\n";
    let error = SchematicCodec::deserialize(bad_pin).unwrap_err();
    assert!(error.0.contains("line 3"), "{error}");

    let bad_coordinate = "ICSTUDIO_SCHEMATIC\t2\nschematic\ts\t0\npos\tR1\t10.5\t0\n";
    let error = SchematicCodec::deserialize(bad_coordinate).unwrap_err();
    assert!(error.0.contains("line 3"), "{error}");
}

#[test]
fn codec_v2_with_empty_terminals_round_trips() {
    let schematic = wire_divider();
    let text = SchematicCodec::serialize(&schematic).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t2\n"), "{text}");
    assert!(
        text.contains("instance\tR1\tprimitive:resistor\tin,\t1k\t\n"),
        "{text}"
    );
    assert!(
        text.contains("instance\tR2\tprimitive:resistor\t,out\t2k\t\n"),
        "{text}"
    );
    let decoded = SchematicCodec::deserialize(&text).unwrap();
    assert_eq!(decoded, schematic);
    assert_eq!(decoded.instances()["R1"].terminals(), ["in", ""]);
}

#[test]
fn wire_joined_empty_terminals_netlist_to_one_synthetic_net() {
    let schematic = wire_divider();
    let library = BTreeMap::new();
    assert_eq!(
        flattened_terminals(&schematic, &library, "R_R1"),
        ["in", "wire_0"]
    );
    assert_eq!(
        flattened_terminals(&schematic, &library, "R_R2"),
        ["wire_0", "out"]
    );
    // Connectivity agrees: the two empty pins are on one net and the
    // named ends are not.
    let empty1 = Terminal {
        instance: "R1".to_string(),
        pin: "1".to_string(),
    };
    let empty2 = Terminal {
        instance: "R2".to_string(),
        pin: "0".to_string(),
    };
    assert!(schematic.are_connected(&[], &empty1, &empty2).unwrap());
    let named = Terminal {
        instance: "R1".to_string(),
        pin: "0".to_string(),
    };
    assert!(!schematic.are_connected(&[], &empty1, &named).unwrap());
    let nets = schematic.connectivity(&[]).unwrap();
    assert!(nets.iter().any(|net| net.name == "wire_0"), "{nets:?}");
}

#[test]
fn wire_joining_named_terminals_uses_first_terminal_name() {
    let schematic = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["in", "mid"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["other", "0"], "2k"))
        .unwrap()
        .with_wire(Wire {
            from: pin("R1", 1),
            to: pin("R2", 0),
            via: Vec::new(),
        })
        .unwrap();
    let library = BTreeMap::new();
    // (instance, pin) order gives R1.1 "mid" before R2.0 "other".
    assert_eq!(
        flattened_terminals(&schematic, &library, "R_R1"),
        ["in", "mid"]
    );
    assert_eq!(
        flattened_terminals(&schematic, &library, "R_R2"),
        ["mid", "0"]
    );
}

#[test]
fn label_renames_the_component_net() {
    // Without the label the joined component would be "mid" (the
    // first named terminal in (instance, pin) order).
    let labelled = graphical_sample();
    let library = BTreeMap::new();
    assert_eq!(
        flattened_terminals(&labelled, &library, "R_R1"),
        ["in", "out"]
    );
    assert_eq!(
        flattened_terminals(&labelled, &library, "R_R2"),
        ["out", "0"]
    );
}

#[test]
fn conflicting_labels_on_one_component_are_an_error() {
    let schematic = graphical_sample()
        .with_label(NetLabel {
            net: "mid".to_string(),
            position: (200, 100),
        })
        .unwrap();
    let error = schematic.validate().unwrap_err();
    assert!(error.0.contains("conflicting"), "{error}");
    assert!(error.0.contains("mid"), "{error}");
    assert!(error.0.contains("out"), "{error}");
    let error = netlist(&schematic, &BTreeMap::new()).unwrap_err();
    assert!(error.0.contains("conflicting"), "{error}");
}

#[test]
fn dangling_wire_endpoints_are_errors() {
    let base = || {
        Schematic::new("s")
            .unwrap()
            .with_instance(resistor("R1", &["a", "b"], "1k"))
            .unwrap()
    };
    // Unknown instance (recorded by the builder, rejected by validate).
    let schematic = base()
        .with_wire(Wire {
            from: pin("R1", 0),
            to: pin("NOPE", 0),
            via: Vec::new(),
        })
        .unwrap();
    let error = schematic.validate().unwrap_err();
    assert!(error.0.contains("NOPE"), "{error}");
    let error = netlist(&schematic, &BTreeMap::new()).unwrap_err();
    assert!(error.0.contains("NOPE"), "{error}");

    // Pin index past the instance's terminals.
    let schematic = base()
        .with_wire(Wire {
            from: pin("R1", 9),
            to: pin("R1", 0),
            via: Vec::new(),
        })
        .unwrap();
    let error = schematic.validate().unwrap_err();
    assert!(error.0.contains("pin 9"), "{error}");
    assert!(error.0.contains("R1"), "{error}");
}

#[test]
fn duplicate_wires_are_rejected_including_reversed() {
    let wire = Wire {
        from: pin("R1", 0),
        to: pin("R2", 0),
        via: Vec::new(),
    };
    let reversed = Wire {
        from: pin("R2", 0),
        to: pin("R1", 0),
        via: Vec::new(),
    };
    let schematic = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["c", "d"], "2k"))
        .unwrap()
        .with_wire(wire)
        .unwrap();
    let error = schematic.clone().with_wire(reversed).unwrap_err();
    assert!(error.0.contains("duplicate wire"), "{error}");
    // And structurally, via a patch literal that bypasses the builder.
    let patch = SchematicPatch::new(vec![PatchOp::AddWire(Wire {
        from: pin("R2", 0),
        to: pin("R1", 0),
        via: Vec::new(),
    })]);
    let error = patch.apply(&schematic).unwrap_err();
    assert!(error.0.contains("duplicate wire"), "{error}");
}

#[test]
fn off_grid_and_out_of_bounds_positions_are_errors() {
    let base = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap();
    // Builder-time (intrinsic) rejection.
    let error = base.clone().with_position("R1", (10, 50)).unwrap_err();
    assert!(error.0.contains("grid"), "{error}");
    let error = base
        .clone()
        .with_position("R1", (1_000_000_050, 0))
        .unwrap_err();
    assert!(error.0.contains("outside"), "{error}");
    // Patch-construction rejection.
    assert!(PatchOp::set_position("R1", (10, 50)).is_err());
    // Patch-literal application rejection (bypasses the constructor).
    let patch = SchematicPatch::new(vec![PatchOp::SetPosition {
        instance: "R1".to_string(),
        position: (25, 0),
    }]);
    let error = patch.apply(&base).unwrap_err();
    assert!(error.0.contains("grid"), "{error}");
    // Multiples of 50, including negatives and zero, are on-grid.
    assert!(base.clone().with_position("R1", (-100, 0)).is_ok());
    assert!(base.with_position("R1", (0, 0)).is_ok());
}

#[test]
fn positions_and_labels_must_reference_existing_things() {
    let base = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap();
    let schematic = base.clone().with_position("NOPE", (0, 0)).unwrap();
    let error = schematic.validate().unwrap_err();
    assert!(error.0.contains("NOPE"), "{error}");
    assert!(error.0.contains("position"), "{error}");

    let schematic = base
        .with_label(NetLabel {
            net: "unused".to_string(),
            position: (0, 0),
        })
        .unwrap();
    let error = schematic.validate().unwrap_err();
    assert!(error.0.contains("unused"), "{error}");
    assert!(error.0.contains("not used"), "{error}");

    // A malformed label net (bus index out of range) is rejected at
    // construction, and a bus label needs every bit used.
    assert!(NetLabel::new("data[256]", (0, 0)).is_err());
    let bus = Schematic::new("b")
        .unwrap()
        .with_port("data[1:0]")
        .unwrap()
        .with_instance(resistor("R1", &["data[0]", "x"], "1k"))
        .unwrap()
        .with_label(NetLabel {
            net: "data[1:0]".to_string(),
            position: (0, 0),
        })
        .unwrap();
    // data[0] via the terminal and data[1] via the port: both used.
    bus.validate().unwrap();
    let partial = Schematic::new("b")
        .unwrap()
        .with_instance(resistor("R1", &["data[0]", "x"], "1k"))
        .unwrap()
        .with_label(NetLabel {
            net: "data[1:0]".to_string(),
            position: (0, 0),
        })
        .unwrap();
    let error = partial.validate().unwrap_err();
    assert!(error.0.contains("data[1:0]"), "{error}");
}

#[test]
fn graphical_patch_ops_apply_and_remove() {
    let base = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "mid"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["out", "0"], "2k"))
        .unwrap();
    let wire = Wire {
        from: pin("R1", 1),
        to: pin("R2", 0),
        via: Vec::new(),
    };
    let label = NetLabel {
        net: "out".to_string(),
        position: (100, 50),
    };
    let patch = SchematicPatch::new(vec![
        PatchOp::set_position("R1", (200, 150)).unwrap(),
        PatchOp::add_wire(wire.clone()).unwrap(),
        PatchOp::add_label(label.clone()).unwrap(),
    ]);
    assert_eq!(
        patch.describe(),
        "3 operations: set_position x1, add_wire x1, add_label x1"
    );
    let patched = patch.apply(&base).unwrap();
    // Input untouched, revision not advanced.
    assert!(base.positions().is_empty() && base.wires().is_empty() && base.labels().is_empty());
    assert_eq!(patched.revision(), 0);
    assert_eq!(patched.position("R1"), Some((200, 150)));
    assert_eq!(patched.wires(), std::slice::from_ref(&wire));
    assert_eq!(patched.labels(), std::slice::from_ref(&label));
    // The patched design is a v2 schematic.
    let text = SchematicCodec::serialize(&patched).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t2\n"), "{text}");

    // Removal: the wire by reversed endpoints, the label by exact value.
    let removal = SchematicPatch::new(vec![
        PatchOp::remove_wire(Wire {
            from: pin("R2", 0),
            to: pin("R1", 1),
            via: Vec::new(),
        })
        .unwrap(),
        PatchOp::remove_label(label.clone()).unwrap(),
    ]);
    let unpatched = removal.apply(&patched).unwrap();
    assert!(unpatched.wires().is_empty() && unpatched.labels().is_empty());
    assert_eq!(unpatched.position("R1"), Some((200, 150)));

    // Removal by bare net name selects the label carrying that net.
    let by_net = SchematicPatch::new(vec![PatchOp::remove_label("out").unwrap()]);
    assert!(by_net.apply(&patched).unwrap().labels().is_empty());

    // Removing what is not there is an error, and the patch is atomic:
    // a valid first operation is discarded with the failing second.
    let missing_wire = SchematicPatch::new(vec![
        PatchOp::set_position("R2", (0, 0)).unwrap(),
        PatchOp::remove_wire(Wire {
            from: pin("R1", 0),
            to: pin("R2", 1),
            via: Vec::new(),
        })
        .unwrap(),
    ]);
    let error = missing_wire.apply(&patched).unwrap_err();
    assert!(error.0.contains("does not exist"), "{error}");
    assert_eq!(patched.position("R2"), None);
    assert!(
        SchematicPatch::new(vec![PatchOp::remove_label("nope").unwrap()])
            .apply(&patched)
            .is_err()
    );
    // Setting a position on a missing instance is an error.
    assert!(
        SchematicPatch::new(vec![PatchOp::set_position("NOPE", (0, 0)).unwrap()])
            .apply(&patched)
            .is_err()
    );
    // A dangling wire in a patch discards the whole patch.
    let dangling = SchematicPatch::new(vec![
        PatchOp::set_position("R2", (50, 50)).unwrap(),
        PatchOp::add_wire(Wire {
            from: pin("R1", 0),
            to: pin("NOPE", 0),
            via: Vec::new(),
        })
        .unwrap(),
    ]);
    assert!(dangling.apply(&patched).is_err());
    assert_eq!(patched.position("R2"), None);
}

#[test]
fn removing_an_instance_removes_its_position_and_wires() {
    let schematic = wire_divider().with_position("R1", (100, 0)).unwrap();
    let patch = SchematicPatch::new(vec![PatchOp::remove_instance("R1").unwrap()]);
    let patched = patch.apply(&schematic).unwrap();
    assert!(!patched.instances().contains_key("R1"));
    assert!(patched.position("R1").is_none());
    assert!(patched.wires().is_empty());
}

#[test]
fn empty_subcircuit_terminal_binds_through_its_wire() {
    let divider = Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("R1", &["in", "out"], "1k"))
        .unwrap();
    let mut library = BTreeMap::new();
    library.insert("divider".to_string(), divider);
    let top = Schematic::new("top")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("RS", &["src", "in"], "1k"))
        .unwrap()
        .with_instance(Instance::subcircuit("X1", "divider", nets(&["", "out"])).unwrap())
        .unwrap()
        .with_wire(Wire {
            from: pin("RS", 1),
            to: pin("X1", 0),
            via: Vec::new(),
        })
        .unwrap();
    let flattened = netlist(&top, &library).unwrap();
    let circuit = flattened.circuits().get("top").unwrap();
    assert_eq!(circuit.instances()["R_X1/R1"].terminals, ["in", "out"]);
    assert_eq!(circuit.instances()["R_RS"].terminals, ["src", "in"]);
}

/// Wire-connected CMOS inverter: drains and gates are joined by wires
/// to the named terminals, with labels naming the joined nets. Must
/// netlist through `SpiceParser` (netlist() parses its own output) and
/// the canonical text must re-parse as the same circuit.
#[test]
fn wire_connected_inverter_end_to_end() {
    let mosfet = |name: &str, model: &str, terminals: &[&str]| {
        Instance::primitive(name, DeviceKind::Mosfet, nets(terminals), model).unwrap()
    };
    let schematic = Schematic::new("inv")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap()
        .with_instance(mosfet("MP", "pmos", &["out", "in", "vdd", "vdd"]))
        .unwrap()
        .with_instance(mosfet("MN", "nmos", &["", "", "vss", "vss"]))
        .unwrap()
        .with_position("MP", (0, 100))
        .unwrap()
        .with_position("MN", (0, 300))
        .unwrap()
        .with_wire(Wire {
            from: pin("MP", 0),
            to: pin("MN", 0),
            via: Vec::new(),
        })
        .unwrap()
        .with_wire(Wire {
            from: pin("MP", 1),
            to: pin("MN", 1),
            via: Vec::new(),
        })
        .unwrap()
        .with_label(NetLabel {
            net: "out".to_string(),
            position: (200, 100),
        })
        .unwrap()
        .with_label(NetLabel {
            net: "in".to_string(),
            position: (200, 200),
        })
        .unwrap();

    let flattened = netlist(&schematic, &BTreeMap::new()).unwrap();
    let circuit = flattened.circuits().get("inv").unwrap();
    assert_eq!(circuit.ports(), ["in", "out", "vdd", "vss"]);
    assert_eq!(
        circuit.instances()["M_MP"].terminals,
        ["out", "in", "vdd", "vdd"]
    );
    assert_eq!(
        circuit.instances()["M_MN"].terminals,
        ["out", "in", "vss", "vss"]
    );

    // Re-parse the canonical text through SpiceParser, bridging the
    // writer's title comment and `; kind=` annotations exactly as the
    // bus tests do.
    let text = SpiceWriter::canonical_text(&flattened).unwrap();
    let spice = text
        .lines()
        .map(|line| {
            line.strip_prefix("* ")
                .unwrap_or(line)
                .split(" ; kind=")
                .next()
                .unwrap()
        })
        .collect::<Vec<_>>()
        .join("\n");
    let reparsed = SpiceParser::parse(&spice).unwrap();
    let reparsed_circuit = reparsed.circuits().get("inv").unwrap();
    assert_eq!(reparsed_circuit.ports(), circuit.ports());
    assert_eq!(
        reparsed_circuit.instances()["M_MN"].terminals,
        ["out", "in", "vss", "vss"]
    );
    assert_eq!(
        reparsed_circuit.instances()["M_MP"].terminals,
        ["out", "in", "vdd", "vdd"]
    );

    // And the graphical schematic round-trips through the v2 codec.
    let encoded = SchematicCodec::serialize(&schematic).unwrap();
    assert!(encoded.starts_with("ICSTUDIO_SCHEMATIC\t2\n"), "{encoded}");
    assert_eq!(SchematicCodec::deserialize(&encoded).unwrap(), schematic);
}

// --- Editable wire via points (v2 extension, presentational only) ---

/// `wire_divider` with explicit via points on its only wire.
fn wire_divider_with_via(via: Vec<(i64, i64)>) -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("R1", &["in", ""], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["", "out"], "2k"))
        .unwrap()
        .with_wire(Wire::with_via_points(pin("R1", 1), pin("R2", 0), via).unwrap())
        .unwrap()
}

#[test]
fn wire_via_validation_rejects_off_grid_overlong_and_out_of_bounds() {
    let from = pin("R1", 1);
    let to = pin("R2", 0);
    // Off the 50-unit grid.
    let error = Wire::with_via_points(from.clone(), to.clone(), vec![(10, 50)]).unwrap_err();
    assert!(error.0.contains("grid"), "{error}");
    // More than the cap.
    let many = vec![(0, 0); MAX_WIRE_VIA_POINTS + 1];
    let error = Wire::with_via_points(from.clone(), to.clone(), many).unwrap_err();
    assert!(error.0.contains("via points"), "{error}");
    // Exactly at the cap is accepted.
    assert!(
        Wire::with_via_points(from.clone(), to.clone(), vec![(0, 0); MAX_WIRE_VIA_POINTS]).is_ok()
    );
    // Outside coordinate bounds (on-grid but too large).
    let error =
        Wire::with_via_points(from.clone(), to.clone(), vec![(1_000_000_050, 0)]).unwrap_err();
    assert!(error.0.contains("outside"), "{error}");
    // Builder via `with_wire` with a literal also validates, and the
    // empty-via wire (the default) is unaffected.
    let base = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["c", "d"], "2k"))
        .unwrap();
    let bad = Wire {
        from: pin("R1", 1),
        to: pin("R2", 0),
        via: vec![(25, 0)],
    };
    assert!(base.clone().with_wire(bad).is_err());
    assert!(Wire::new(from.clone(), to).unwrap().via.is_empty());
    // Patch-builder rejection for an off-grid set_wire_via.
    assert!(PatchOp::set_wire_via(0, vec![(10, 0)]).is_err());
}

#[test]
fn v2_codec_round_trips_wire_via_points_and_keeps_empty_via_byte_identical() {
    let with_via = wire_divider_with_via(vec![(100, 50), (200, 50)]);
    let text = SchematicCodec::serialize(&with_via).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t2\n"), "{text}");
    assert!(
        text.contains("wire\tR1\t1\tR2\t0\t100,50;200,50\n"),
        "{text}"
    );
    let decoded = SchematicCodec::deserialize(&text).unwrap();
    assert_eq!(decoded, with_via);
    assert_eq!(decoded.wires()[0].via, [(100, 50), (200, 50)]);
    assert_eq!(SchematicCodec::serialize(&decoded).unwrap(), text);

    // The hand-written historical spelling (no trailing field) decodes
    // to an empty via and re-emits byte-identically (no trailing field).
    let historical = text.replacen("\t100,50;200,50", "", 1);
    let decoded = SchematicCodec::deserialize(&historical).unwrap();
    assert!(decoded.wires()[0].via.is_empty());
    assert_eq!(decoded.wires()[0].from, pin("R1", 1));
    assert_eq!(decoded.wires()[0].to, pin("R2", 0));
    assert_eq!(SchematicCodec::serialize(&decoded).unwrap(), historical);

    // An empty-via wire built in code emits the historical spelling.
    let plain = wire_divider();
    let plain_text = SchematicCodec::serialize(&plain).unwrap();
    assert!(plain_text.contains("wire\tR1\t1\tR2\t0\n"), "{plain_text}");
    assert!(!plain_text.contains("wire\tR1\t1\tR2\t0\t"), "{plain_text}");
}

#[test]
fn v2_codec_rejects_malformed_wire_via_lists_with_line_errors() {
    let head = "ICSTUDIO_SCHEMATIC\t2\nschematic\ts\t0\n\
                instance\tR1\tprimitive:resistor\ta,b\t1k\t\n\
                instance\tR2\tprimitive:resistor\tc,d\t2k\t\n";
    let cases: Vec<String> = vec![
        format!("{head}wire\tR1\t1\tR2\t0\t\n"),        // empty field
        format!("{head}wire\tR1\t1\tR2\t0\t100,50;\n"), // empty point
        format!("{head}wire\tR1\t1\tR2\t0\t100\n"),     // missing comma
        format!("{head}wire\tR1\t1\tR2\t0\t100,50,25\n"), // extra comma
        format!("{head}wire\tR1\t1\tR2\t0\tx,50\n"),    // non-integer
        format!("{head}wire\tR1\t1\tR2\t0\t10,50\n"),   // off grid
        format!("{head}wire\tR1\t1\tR2\t0\t1000000050,0\n"), // out of bounds
        format!(
            "{head}wire\tR1\t1\tR2\t0\t{}\n",
            vec!["0,0"; MAX_WIRE_VIA_POINTS + 1].join(";")
        ), // over the cap
        format!("{head}wire\tR1\t1\tR2\t0\t100,50\t999,999\n"), // too many fields
    ];
    for bad in &cases {
        let error = SchematicCodec::deserialize(bad).unwrap_err();
        assert!(error.0.contains("line 5"), "{error} in {bad:?}");
    }
}

#[test]
fn wire_via_points_do_not_change_connectivity_or_net_names() {
    let library = BTreeMap::new();
    let plain = wire_divider();
    let routed = wire_divider_with_via(vec![(100, 50), (200, 50), (200, 150)]);
    for device in ["R_R1", "R_R2"] {
        assert_eq!(
            flattened_terminals(&plain, &library, device),
            flattened_terminals(&routed, &library, device),
            "{device}"
        );
    }
    // The whole flattened netlists are identical.
    let plain_flat = netlist(&plain, &library).unwrap();
    let routed_flat = netlist(&routed, &library).unwrap();
    assert_eq!(
        SpiceWriter::canonical_text(&plain_flat).unwrap(),
        SpiceWriter::canonical_text(&routed_flat).unwrap()
    );
    // Connectivity agrees too: same named nets, same connected pairs.
    let plain_nets = plain.connectivity(&[]).unwrap();
    let routed_nets = routed.connectivity(&[]).unwrap();
    assert_eq!(
        plain_nets
            .iter()
            .map(|net| net.name.clone())
            .collect::<Vec<_>>(),
        routed_nets
            .iter()
            .map(|net| net.name.clone())
            .collect::<Vec<_>>()
    );
    let empty1 = Terminal {
        instance: "R1".to_string(),
        pin: "1".to_string(),
    };
    let empty2 = Terminal {
        instance: "R2".to_string(),
        pin: "0".to_string(),
    };
    assert!(routed.are_connected(&[], &empty1, &empty2).unwrap());
}

#[test]
fn set_wire_via_patch_replaces_one_wire_all_or_nothing() {
    let base = wire_divider();
    let patch = SchematicPatch::new(vec![
        PatchOp::set_wire_via(0, vec![(100, 50), (200, 50)]).unwrap(),
    ]);
    assert_eq!(patch.describe(), "1 operations: set_wire_via x1");
    let patched = patch.apply(&base).unwrap();
    // Input untouched, endpoints unchanged, revision not advanced.
    assert!(base.wires()[0].via.is_empty());
    assert_eq!(patched.revision(), 0);
    assert_eq!(patched.wires()[0].from, pin("R1", 1));
    assert_eq!(patched.wires()[0].to, pin("R2", 0));
    assert_eq!(patched.wires()[0].via, [(100, 50), (200, 50)]);
    // Clearing the via list restores the plain wire.
    let cleared = SchematicPatch::new(vec![PatchOp::set_wire_via(0, Vec::new()).unwrap()])
        .apply(&patched)
        .unwrap();
    assert_eq!(cleared.wires(), base.wires());
    // Builder support for adding a wire that already carries vias.
    let no_wires = Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("R1", &["in", ""], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["", "out"], "2k"))
        .unwrap();
    let added = SchematicPatch::new(vec![
        PatchOp::add_wire_with_via(pin("R1", 1), pin("R2", 0), vec![(50, 50)]).unwrap(),
    ])
    .apply(&no_wires)
    .unwrap();
    assert_eq!(added.wires()[0].via, [(50, 50)]);

    // Out-of-range index fails the whole patch (a valid first op is
    // discarded with it), and a literal bypassing the builder is
    // re-validated at apply time.
    let atomic = SchematicPatch::new(vec![
        PatchOp::set_wire_via(0, vec![(100, 50)]).unwrap(),
        PatchOp::set_wire_via(9, vec![(100, 50)]).unwrap(),
    ]);
    let error = atomic.apply(&base).unwrap_err();
    assert!(error.0.contains("out of range"), "{error}");
    assert!(base.wires()[0].via.is_empty());
    let literal = SchematicPatch::new(vec![PatchOp::SetWireVia {
        index: 0,
        via: vec![(10, 0)],
    }]);
    assert!(literal.apply(&base).is_err());
}

#[test]
fn remove_wire_at_index_patch_removes_one_wire_all_or_nothing() {
    let second = Wire {
        from: pin("R2", 1),
        to: pin("R3", 0),
        via: Vec::new(),
    };
    let base = wire_divider()
        .with_instance(resistor("R3", &["", "gnd"], "3k"))
        .unwrap()
        .with_wire(second.clone())
        .unwrap();
    assert_eq!(base.wires().len(), 2);

    // The builder and the literal variant agree; describe names the op.
    let operation = PatchOp::remove_wire_at_index(0).unwrap();
    assert_eq!(operation.kind(), "remove_wire_at_index");
    let patch = SchematicPatch::new(vec![operation]);
    assert_eq!(patch.describe(), "1 operations: remove_wire_at_index x1");
    let patched = patch.apply(&base).unwrap();
    // Only the indexed wire is gone; input untouched, revision kept.
    assert_eq!(patched.wires(), std::slice::from_ref(&second));
    assert_eq!(base.wires().len(), 2);
    assert_eq!(patched.revision(), base.revision());
    let literal = SchematicPatch::new(vec![PatchOp::RemoveWireAtIndex { index: 1 }])
        .apply(&base)
        .unwrap();
    assert_eq!(literal.wires().len(), 1);
    assert_eq!(literal.wires()[0].from, pin("R1", 1));

    // Out-of-range index fails the whole patch (a valid first op is
    // discarded with it), with the indexed-operation error shape.
    let atomic = SchematicPatch::new(vec![
        PatchOp::set_position("R1", (100, 100)).unwrap(),
        PatchOp::remove_wire_at_index(9).unwrap(),
    ]);
    let error = atomic.apply(&base).unwrap_err();
    assert!(error.0.contains("wire index 9 is out of range"), "{error}");
    assert_eq!(base.position("R1"), None);
    // Index 0 on a wire-free schematic is out of range too.
    let empty = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap();
    assert!(
        SchematicPatch::new(vec![PatchOp::remove_wire_at_index(0).unwrap()])
            .apply(&empty)
            .is_err()
    );
}

// --- Graphical instance orientations (presentational only) ---

#[test]
fn orientation_tokens_and_helpers_cycle_the_eight_variants() {
    use Orientation::*;
    assert_eq!(Orientation::default(), R0);
    let tokens = [
        (R0, "R0"),
        (R90, "R90"),
        (R180, "R180"),
        (R270, "R270"),
        (MX, "MX"),
        (MY, "MY"),
        (MXR90, "MXR90"),
        (MYR90, "MYR90"),
    ];
    for (orientation, token) in tokens {
        assert_eq!(orientation.text(), token);
        assert_eq!(orientation.to_string(), token);
        assert_eq!(Orientation::parse(token).unwrap(), orientation);
    }
    assert!(Orientation::parse("R45").is_err());
    assert!(Orientation::parse("mx").is_err());
    assert!(Orientation::parse("").is_err());

    // rotate90 advances the angle by 90 degrees, mirror bit preserved.
    assert_eq!(R0.rotate90(), R90);
    assert_eq!(R90.rotate90(), R180);
    assert_eq!(R180.rotate90(), R270);
    assert_eq!(R270.rotate90(), R0);
    assert_eq!(MX.rotate90(), MXR90);
    assert_eq!(MXR90.rotate90(), MY);
    assert_eq!(MY.rotate90(), MYR90);
    assert_eq!(MYR90.rotate90(), MX);
    for orientation in Orientation::ALL {
        assert_eq!(
            orientation.rotate90().is_mirrored(),
            orientation.is_mirrored()
        );
        assert_eq!(
            orientation.rotate90().angle_degrees(),
            (orientation.angle_degrees() + 90) % 360
        );
        // Four quarter turns return to the start.
        assert_eq!(
            orientation.rotate90().rotate90().rotate90().rotate90(),
            orientation
        );
    }

    // mirrored toggles the mirror bit, angle preserved.
    assert_eq!(R0.mirrored(), MX);
    assert_eq!(MX.mirrored(), R0);
    assert_eq!(R90.mirrored(), MXR90);
    assert_eq!(MXR90.mirrored(), R90);
    assert_eq!(R180.mirrored(), MY);
    assert_eq!(MY.mirrored(), R180);
    assert_eq!(R270.mirrored(), MYR90);
    assert_eq!(MYR90.mirrored(), R270);
    for orientation in Orientation::ALL {
        assert_ne!(
            orientation.mirrored().is_mirrored(),
            orientation.is_mirrored()
        );
        assert_eq!(
            orientation.mirrored().angle_degrees(),
            orientation.angle_degrees()
        );
        assert_eq!(orientation.mirrored().mirrored(), orientation);
    }
}

#[test]
fn orientations_default_to_r0_and_validate_instance_names() {
    let base = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["c", "d"], "2k"))
        .unwrap();

    // Absent means R0, for known and unknown names alike.
    assert_eq!(base.orientation("R1"), Orientation::R0);
    assert_eq!(base.orientation("NOPE"), Orientation::R0);
    assert!(base.orientations().is_empty());

    let oriented = base
        .clone()
        .with_orientation("R1", Orientation::MXR90)
        .unwrap();
    assert_eq!(oriented.orientation("R1"), Orientation::MXR90);
    assert_eq!(oriented.orientation("R2"), Orientation::R0);
    assert_eq!(
        oriented.orientations(),
        &BTreeMap::from([("R1".to_string(), Orientation::MXR90)])
    );
    oriented.validate().unwrap();

    // Setting R0 again clears the record: absence and R0 are one state.
    let cleared = oriented
        .clone()
        .with_orientation("R1", Orientation::R0)
        .unwrap();
    assert_eq!(cleared, base);
    assert!(cleared.orientations().is_empty());

    // An orientation may be recorded before its instance (builder
    // semantics, like positions), but validating a schematic whose
    // instance never arrives names the unknown instance.
    let dangling = base
        .clone()
        .with_orientation("NOPE", Orientation::R90)
        .unwrap();
    let error = dangling.validate().unwrap_err();
    assert!(error.0.contains("orientation"), "{error}");
    assert!(error.0.contains("NOPE"), "{error}");
    // And an invalid instance name is rejected at build time.
    assert!(
        base.clone()
            .with_orientation("bad name", Orientation::R90)
            .is_err()
    );
}

#[test]
fn v2_codec_round_trips_orientations_and_keeps_v1_bytes_without_them() {
    // Orientation only (no positions/wires/labels): version 2 with a
    // single orient record, byte-stable through a round trip.
    let schematic = Schematic::new("s")
        .unwrap()
        .with_revision(3)
        .with_port("in")
        .unwrap()
        .with_instance(resistor("R1", &["in", "out"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["out", "0"], "2k"))
        .unwrap()
        .with_orientation("R1", Orientation::R90)
        .unwrap()
        .with_orientation("R2", Orientation::MY)
        .unwrap();
    let text = SchematicCodec::serialize(&schematic).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t2\n"), "{text}");
    assert!(text.contains("orient\tR1\tR90\n"), "{text}");
    assert!(text.contains("orient\tR2\tMY\n"), "{text}");
    let decoded = SchematicCodec::deserialize(&text).unwrap();
    assert_eq!(decoded, schematic);
    assert_eq!(decoded.orientation("R1"), Orientation::R90);
    assert_eq!(decoded.orientation("R2"), Orientation::MY);
    assert_eq!(SchematicCodec::serialize(&decoded).unwrap(), text);

    // Every non-default token round-trips.
    for orientation in Orientation::ALL {
        if orientation == Orientation::R0 {
            continue;
        }
        let one = Schematic::new("s")
            .unwrap()
            .with_instance(resistor("R1", &["a", "b"], "1k"))
            .unwrap()
            .with_orientation("R1", orientation)
            .unwrap();
        let encoded = SchematicCodec::serialize(&one).unwrap();
        assert!(
            encoded.contains(&format!("orient\tR1\t{}\n", orientation.text())),
            "{encoded}"
        );
        assert_eq!(SchematicCodec::deserialize(&encoded).unwrap(), one);
    }

    // A v2 file written before orientations existed (graphical
    // records, but no orient lines) re-emits byte-for-byte, with no
    // orient records invented.
    let legacy = graphical_sample();
    let legacy_text = SchematicCodec::serialize(&legacy).unwrap();
    assert!(!legacy_text.contains("orient\t"), "{legacy_text}");
    assert_eq!(
        SchematicCodec::serialize(&SchematicCodec::deserialize(&legacy_text).unwrap()).unwrap(),
        legacy_text
    );

    // Hand-written v2: an orient record may precede its instance
    // record (graphical records apply once every instance is known),
    // as may the other graphical records.
    let head_first = "ICSTUDIO_SCHEMATIC\t2\n\
        schematic\ts\t0\n\
        orient\tR1\tMXR90\n\
        instance\tR1\tprimitive:resistor\ta,b\t1k\t\n";
    let decoded = SchematicCodec::deserialize(head_first).unwrap();
    assert_eq!(decoded.orientation("R1"), Orientation::MXR90);
    // Canonical emission orders orient records after the instances.
    let emitted = SchematicCodec::serialize(&decoded).unwrap();
    assert!(emitted.contains("orient\tR1\tMXR90\n"), "{emitted}");

    // An explicit R0 record in a v2 file reads as the default and
    // re-emits without a record (canonical absence).
    let explicit_r0 = "ICSTUDIO_SCHEMATIC\t2\n\
        schematic\ts\t0\n\
        instance\tR1\tprimitive:resistor\ta,b\t1k\t\n\
        orient\tR1\tR0\n";
    let decoded = SchematicCodec::deserialize(explicit_r0).unwrap();
    assert_eq!(decoded.orientation("R1"), Orientation::R0);
    assert!(decoded.orientations().is_empty());
    assert_eq!(
        SchematicCodec::serialize(&decoded).unwrap(),
        explicit_r0
            .replacen("ICSTUDIO_SCHEMATIC\t2", "ICSTUDIO_SCHEMATIC\t1", 1)
            .replacen("orient\tR1\tR0\n", "", 1)
    );
}

#[test]
fn codec_rejects_v1_duplicate_malformed_and_dangling_orientations() {
    // Orientation records in a v1 file are an error, exactly like the
    // other graphical records.
    let v1_orient = "ICSTUDIO_SCHEMATIC\t1\nschematic\ts\t0\norient\tR1\tR90\n";
    let error = SchematicCodec::deserialize(v1_orient).unwrap_err();
    assert!(error.0.contains("line 3"), "{error}");
    assert!(error.0.contains("version 2"), "{error}");

    let head = "ICSTUDIO_SCHEMATIC\t2\nschematic\ts\t0\n\
                instance\tR1\tprimitive:resistor\ta,b\t1k\t\n";
    // Duplicate record for one instance (even a different token).
    let duplicate = format!("{head}orient\tR1\tR90\norient\tR1\tMX\n");
    let error = SchematicCodec::deserialize(&duplicate).unwrap_err();
    assert!(error.0.contains("line 5"), "{error}");
    assert!(error.0.contains("duplicate orientation"), "{error}");
    assert!(error.0.contains("R1"), "{error}");
    // Unknown token, wrong field counts, and a dangling instance are
    // all rejected (token/arity with the line number).
    for bad in [
        format!("{head}orient\tR1\tR45\n"),
        format!("{head}orient\tR1\n"),
        format!("{head}orient\tR1\tR90\textra\n"),
        format!("{head}orient\n"),
    ] {
        let error = SchematicCodec::deserialize(&bad).unwrap_err();
        assert!(error.0.contains("line 4"), "{error} in {bad:?}");
    }
    let dangling = format!("{head}orient\tNOPE\tR90\n");
    let error = SchematicCodec::deserialize(&dangling).unwrap_err();
    assert!(error.0.contains("orientation"), "{error}");
    assert!(error.0.contains("NOPE"), "{error}");
}

#[test]
fn set_orientation_patch_applies_all_or_nothing() {
    let base = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["c", "d"], "2k"))
        .unwrap();
    let patch = SchematicPatch::new(vec![
        PatchOp::set_orientation("R1", Orientation::R270).unwrap(),
    ]);
    assert_eq!(patch.describe(), "1 operations: set_orientation x1");
    let patched = patch.apply(&base).unwrap();
    // Input untouched, revision not advanced.
    assert_eq!(base.orientation("R1"), Orientation::R0);
    assert_eq!(patched.revision(), 0);
    assert_eq!(patched.orientation("R1"), Orientation::R270);
    assert_eq!(patched.orientation("R2"), Orientation::R0);
    // The patched design is a v2 schematic carrying the orient record.
    let text = SchematicCodec::serialize(&patched).unwrap();
    assert!(text.contains("orient\tR1\tR270\n"), "{text}");

    // Setting R0 clears the record again.
    let cleared = SchematicPatch::new(vec![
        PatchOp::set_orientation("R1", Orientation::R0).unwrap(),
    ])
    .apply(&patched)
    .unwrap();
    assert_eq!(cleared, base);

    // An unknown instance fails the whole patch: the valid first
    // operation is discarded with it, and the input is untouched.
    let atomic = SchematicPatch::new(vec![
        PatchOp::set_orientation("R2", Orientation::MX).unwrap(),
        PatchOp::set_orientation("NOPE", Orientation::R90).unwrap(),
    ]);
    let error = atomic.apply(&base).unwrap_err();
    assert!(error.0.contains("unknown instance"), "{error}");
    assert!(error.0.contains("NOPE"), "{error}");
    assert_eq!(base.orientation("R2"), Orientation::R0);
    assert!(base.orientations().is_empty());

    // describe() counts the operation kind among others.
    let mixed = SchematicPatch::new(vec![
        PatchOp::set_position("R1", (100, 0)).unwrap(),
        PatchOp::set_orientation("R1", Orientation::MY).unwrap(),
        PatchOp::set_orientation("R2", Orientation::MYR90).unwrap(),
    ]);
    assert_eq!(
        mixed.describe(),
        "3 operations: set_position x1, set_orientation x2"
    );

    // Removing an instance cascades to its orientation record.
    let removed = SchematicPatch::new(vec![
        PatchOp::set_orientation("R1", Orientation::R90).unwrap(),
    ])
    .apply(&base)
    .unwrap();
    let removed = SchematicPatch::new(vec![PatchOp::remove_instance("R1").unwrap()])
        .apply(&removed)
        .unwrap();
    assert!(!removed.instances().contains_key("R1"));
    assert!(removed.orientations().is_empty());
    assert_eq!(removed.orientation("R1"), Orientation::R0);
}

#[test]
fn orientations_do_not_change_netlisting_or_connectivity() {
    let library = BTreeMap::new();
    let plain = wire_divider();
    let plain_flat = netlist(&plain, &library).unwrap();
    let plain_text = SpiceWriter::canonical_text(&plain_flat).unwrap();

    // Every orientation of every instance: flattened netlist and
    // connectivity are identical, because pins are still identified
    // by terminal index.
    for orientation in Orientation::ALL {
        let oriented = plain
            .clone()
            .with_orientation("R1", orientation)
            .unwrap()
            .with_orientation("R2", orientation.rotate90())
            .unwrap();
        let flattened = netlist(&oriented, &library).unwrap();
        assert_eq!(
            SpiceWriter::canonical_text(&flattened).unwrap(),
            plain_text,
            "orientation {orientation}"
        );
        assert_eq!(
            flattened_terminals(&oriented, &library, "R_R1"),
            flattened_terminals(&plain, &library, "R_R1"),
            "orientation {orientation}"
        );
        assert_eq!(
            oriented
                .connectivity(&[])
                .unwrap()
                .iter()
                .map(|net| net.name.clone())
                .collect::<Vec<_>>(),
            plain
                .connectivity(&[])
                .unwrap()
                .iter()
                .map(|net| net.name.clone())
                .collect::<Vec<_>>(),
            "orientation {orientation}"
        );
    }

    // A rotated subcircuit instance still binds terminal i to port i.
    let divider = Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("R1", &["in", "out"], "1k"))
        .unwrap();
    let mut lib = BTreeMap::new();
    lib.insert("divider".to_string(), divider);
    let top = |orientation: Orientation| {
        Schematic::new("top")
            .unwrap()
            .with_port("in")
            .unwrap()
            .with_port("out")
            .unwrap()
            .with_instance(Instance::subcircuit("X1", "divider", nets(&["in", "out"])).unwrap())
            .unwrap()
            .with_orientation("X1", orientation)
            .unwrap()
    };
    let plain_top = top(Orientation::R0);
    for orientation in Orientation::ALL {
        assert_eq!(
            SpiceWriter::canonical_text(&netlist(&top(orientation), &lib).unwrap()).unwrap(),
            SpiceWriter::canonical_text(&netlist(&plain_top, &lib).unwrap()).unwrap(),
            "orientation {orientation}"
        );
    }
}

// --- Per-port electrical directions ---

#[test]
fn port_directions_default_to_bidirectional_and_validate_port_names() {
    let base = Schematic::new("s")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("R1", &["in", "out"], "1k"))
        .unwrap();

    // Absent means Bidirectional, for known and unknown ports alike.
    assert_eq!(base.port_direction("in"), PinDirection::Bidirectional);
    assert_eq!(base.port_direction("NOPE"), PinDirection::Bidirectional);
    assert!(base.port_directions().is_empty());

    let directed = base
        .clone()
        .with_port_direction("in", PinDirection::Input)
        .unwrap()
        .with_port_direction("out", PinDirection::Passive)
        .unwrap();
    assert_eq!(directed.port_direction("in"), PinDirection::Input);
    assert_eq!(directed.port_direction("out"), PinDirection::Passive);
    assert_eq!(
        directed.port_directions(),
        &BTreeMap::from([
            ("in".to_string(), PinDirection::Input),
            ("out".to_string(), PinDirection::Passive),
        ])
    );
    directed.validate().unwrap();

    // Setting Bidirectional again clears the record: absence and
    // Bidirectional are one state.
    let cleared = directed
        .clone()
        .with_port_direction("in", PinDirection::Bidirectional)
        .unwrap()
        .with_port_direction("out", PinDirection::Bidirectional)
        .unwrap();
    assert_eq!(cleared, base);
    assert!(cleared.port_directions().is_empty());

    // A direction may be recorded before its port (builder
    // semantics, like orientations), but validating a schematic
    // whose port never arrives names the unknown port.
    let dangling = base
        .clone()
        .with_port_direction("NOPE", PinDirection::Output)
        .unwrap();
    let error = dangling.validate().unwrap_err();
    assert!(error.0.contains("port direction"), "{error}");
    assert!(error.0.contains("unknown port"), "{error}");
    assert!(error.0.contains("NOPE"), "{error}");
    // And an invalid port reference is rejected at build time.
    assert!(
        base.clone()
            .with_port_direction("bad name", PinDirection::Input)
            .is_err()
    );
    assert!(
        base.clone()
            .with_port_direction("", PinDirection::Input)
            .is_err()
    );
}

#[test]
fn v2_codec_round_trips_port_directions_and_keeps_default_bytes() {
    // Direction only (no graphical records): version 2 with
    // portdir records, byte-stable through a round trip.
    let schematic = Schematic::new("s")
        .unwrap()
        .with_revision(3)
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_instance(resistor("R1", &["in", "out"], "1k"))
        .unwrap()
        .with_port_direction("in", PinDirection::Input)
        .unwrap()
        .with_port_direction("out", PinDirection::Output)
        .unwrap()
        .with_port_direction("vdd", PinDirection::Power)
        .unwrap();
    let text = SchematicCodec::serialize(&schematic).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t2\n"), "{text}");
    assert!(text.contains("portdir\tin\tinput\n"), "{text}");
    assert!(text.contains("portdir\tout\toutput\n"), "{text}");
    assert!(text.contains("portdir\tvdd\tpower\n"), "{text}");
    let decoded = SchematicCodec::deserialize(&text).unwrap();
    assert_eq!(decoded, schematic);
    assert_eq!(decoded.port_direction("in"), PinDirection::Input);
    assert_eq!(decoded.port_direction("vdd"), PinDirection::Power);
    assert_eq!(SchematicCodec::serialize(&decoded).unwrap(), text);

    // Every non-default token round-trips.
    for direction in PinDirection::ALL {
        if direction == PinDirection::Bidirectional {
            continue;
        }
        let one = Schematic::new("s")
            .unwrap()
            .with_port("p")
            .unwrap()
            .with_instance(resistor("R1", &["p", "q"], "1k"))
            .unwrap()
            .with_port_direction("p", direction)
            .unwrap();
        let encoded = SchematicCodec::serialize(&one).unwrap();
        assert!(
            encoded.contains(&format!("portdir\tp\t{}\n", direction.text())),
            "{encoded}"
        );
        assert_eq!(SchematicCodec::deserialize(&encoded).unwrap(), one);
    }

    // Portdir records follow orient records in canonical emission.
    let both = schematic
        .clone()
        .with_instance(resistor("R2", &["out", "vdd"], "2k"))
        .unwrap()
        .with_orientation("R1", Orientation::R90)
        .unwrap();
    let both_text = SchematicCodec::serialize(&both).unwrap();
    let orient_at = both_text.find("orient\tR1\tR90\n").expect("orient");
    let portdir_at = both_text.find("portdir\tin\tinput\n").expect("portdir");
    assert!(orient_at < portdir_at, "{both_text}");

    // A direction-free schematic is byte-identical to the v1 bytes
    // before port directions existed, whether the default was set
    // explicitly or never touched.
    let plain = Schematic::new("s")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_instance(resistor("R1", &["in", "out"], "1k"))
        .unwrap();
    let plain_text = SchematicCodec::serialize(&plain).unwrap();
    assert!(
        plain_text.starts_with("ICSTUDIO_SCHEMATIC\t1\n"),
        "{plain_text}"
    );
    assert!(!plain_text.contains("portdir\t"), "{plain_text}");
    let explicit_default = plain
        .clone()
        .with_port_direction("in", PinDirection::Bidirectional)
        .unwrap();
    assert_eq!(explicit_default, plain);
    assert_eq!(
        SchematicCodec::serialize(&explicit_default).unwrap(),
        plain_text
    );

    // Hand-written v2: a portdir record may precede its port
    // record (records apply once every port is known).
    let head_first = "ICSTUDIO_SCHEMATIC\t2\n\
        schematic\ts\t0\n\
        portdir\tin\tpassive\n\
        port\tin\n\
        instance\tR1\tprimitive:resistor\tin,out\t1k\t\n";
    let decoded = SchematicCodec::deserialize(head_first).unwrap();
    assert_eq!(decoded.port_direction("in"), PinDirection::Passive);

    // An explicit bidirectional record in a v2 file reads as the
    // default and re-emits without a record (canonical absence).
    let explicit_bi = "ICSTUDIO_SCHEMATIC\t2\n\
        schematic\ts\t0\n\
        port\tin\n\
        instance\tR1\tprimitive:resistor\tin,out\t1k\t\n\
        portdir\tin\tbidirectional\n";
    let decoded = SchematicCodec::deserialize(explicit_bi).unwrap();
    assert_eq!(decoded.port_direction("in"), PinDirection::Bidirectional);
    assert!(decoded.port_directions().is_empty());
    assert_eq!(
        SchematicCodec::serialize(&decoded).unwrap(),
        explicit_bi
            .replacen("ICSTUDIO_SCHEMATIC\t2", "ICSTUDIO_SCHEMATIC\t1", 1)
            .replacen("portdir\tin\tbidirectional\n", "", 1)
    );

    // A legacy v2 file with graphical records but no portdir lines
    // re-emits byte-for-byte.
    let legacy = graphical_sample();
    let legacy_text = SchematicCodec::serialize(&legacy).unwrap();
    assert!(!legacy_text.contains("portdir\t"), "{legacy_text}");
    assert_eq!(
        SchematicCodec::serialize(&SchematicCodec::deserialize(&legacy_text).unwrap()).unwrap(),
        legacy_text
    );
}

#[test]
fn codec_rejects_v1_duplicate_malformed_and_dangling_port_directions() {
    let v1_portdir = "ICSTUDIO_SCHEMATIC\t1\nschematic\ts\t0\nportdir\tin\tinput\n";
    let error = SchematicCodec::deserialize(v1_portdir).unwrap_err();
    assert!(error.0.contains("line 3"), "{error}");
    assert!(error.0.contains("version 2"), "{error}");

    let head = "ICSTUDIO_SCHEMATIC\t2\nschematic\ts\t0\nport\tin\n\
                instance\tR1\tprimitive:resistor\tin,out\t1k\t\n";
    // Duplicate record for one port (even a different token).
    let duplicate = format!("{head}portdir\tin\tinput\nportdir\tin\toutput\n");
    let error = SchematicCodec::deserialize(&duplicate).unwrap_err();
    assert!(error.0.contains("line 6"), "{error}");
    assert!(error.0.contains("duplicate port direction"), "{error}");
    assert!(error.0.contains("in"), "{error}");
    // Unknown token, wrong field counts, and a dangling port are
    // all rejected (token/arity with the line number).
    for bad in [
        format!("{head}portdir\tin\tnope\n"),
        format!("{head}portdir\tin\n"),
        format!("{head}portdir\tin\tinput\textra\n"),
        format!("{head}portdir\n"),
        format!("{head}portdir\tin\tInput\n"),
    ] {
        let error = SchematicCodec::deserialize(&bad).unwrap_err();
        assert!(error.0.contains("line 5"), "{error} in {bad:?}");
    }
    let dangling = format!("{head}portdir\tNOPE\tinput\n");
    let error = SchematicCodec::deserialize(&dangling).unwrap_err();
    assert!(error.0.contains("port direction"), "{error}");
    assert!(error.0.contains("unknown port"), "{error}");
    assert!(error.0.contains("NOPE"), "{error}");
}

#[test]
fn set_port_direction_patch_applies_all_or_nothing() {
    let base = Schematic::new("s")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("R1", &["in", "out"], "1k"))
        .unwrap();
    let patch = SchematicPatch::new(vec![
        PatchOp::set_port_direction("in", PinDirection::Input).unwrap(),
    ]);
    assert_eq!(patch.describe(), "1 operations: set_port_direction x1");
    assert_eq!(
        PatchOp::set_port_direction("in", PinDirection::Input)
            .unwrap()
            .kind(),
        "set_port_direction"
    );
    let patched = patch.apply(&base).unwrap();
    // Input untouched, revision not advanced.
    assert_eq!(base.port_direction("in"), PinDirection::Bidirectional);
    assert_eq!(patched.revision(), 0);
    assert_eq!(patched.port_direction("in"), PinDirection::Input);
    assert_eq!(patched.port_direction("out"), PinDirection::Bidirectional);
    let text = SchematicCodec::serialize(&patched).unwrap();
    assert!(text.contains("portdir\tin\tinput\n"), "{text}");

    // Setting Bidirectional clears the record again.
    let cleared = SchematicPatch::new(vec![
        PatchOp::set_port_direction("in", PinDirection::Bidirectional).unwrap(),
    ])
    .apply(&patched)
    .unwrap();
    assert_eq!(cleared, base);

    // The literal variant form applies the same way.
    let literal = SchematicPatch::new(vec![PatchOp::SetPortDirection {
        port: "out".to_string(),
        direction: PinDirection::Passive,
    }])
    .apply(&base)
    .unwrap();
    assert_eq!(literal.port_direction("out"), PinDirection::Passive);

    // An unknown port fails the whole patch: the valid first
    // operation is discarded with it, and the input is untouched.
    let atomic = SchematicPatch::new(vec![
        PatchOp::set_port_direction("out", PinDirection::Output).unwrap(),
        PatchOp::set_port_direction("NOPE", PinDirection::Input).unwrap(),
    ]);
    let error = atomic.apply(&base).unwrap_err();
    assert!(error.0.contains("unknown port"), "{error}");
    assert!(error.0.contains("NOPE"), "{error}");
    assert_eq!(base.port_direction("out"), PinDirection::Bidirectional);
    assert!(base.port_directions().is_empty());
    assert_eq!(atomic.describe(), "2 operations: set_port_direction x2");

    // describe() counts the operation kind among others.
    let mixed = SchematicPatch::new(vec![
        PatchOp::set_orientation("R1", Orientation::MY).unwrap(),
        PatchOp::set_port_direction("in", PinDirection::Input).unwrap(),
        PatchOp::set_port_direction("out", PinDirection::Output).unwrap(),
    ]);
    assert_eq!(
        mixed.describe(),
        "3 operations: set_orientation x1, set_port_direction x2"
    );

    // Removing a port cascades to its direction record.
    let removed = SchematicPatch::new(vec![PatchOp::remove_port("in").unwrap()])
        .apply(&patched)
        .unwrap();
    assert!(!removed.ports().contains(&"in".to_string()));
    assert!(removed.port_directions().is_empty());
    assert_eq!(removed.port_direction("in"), PinDirection::Bidirectional);
    removed.validate().unwrap();
}

#[test]
fn port_directions_do_not_change_netlisting_or_connectivity() {
    let library = BTreeMap::new();
    let plain = wire_divider();
    let plain_flat = netlist(&plain, &library).unwrap();
    let plain_text = SpiceWriter::canonical_text(&plain_flat).unwrap();

    for direction in PinDirection::ALL {
        let directed = plain
            .clone()
            .with_port_direction("in", direction)
            .unwrap()
            .with_port_direction("out", direction.rotate_for_test())
            .unwrap();
        let flattened = netlist(&directed, &library).unwrap();
        assert_eq!(
            SpiceWriter::canonical_text(&flattened).unwrap(),
            plain_text,
            "direction {direction:?}"
        );
        assert_eq!(
            directed
                .connectivity(&[])
                .unwrap()
                .iter()
                .map(|net| net.name.clone())
                .collect::<Vec<_>>(),
            plain
                .connectivity(&[])
                .unwrap()
                .iter()
                .map(|net| net.name.clone())
                .collect::<Vec<_>>(),
            "direction {direction:?}"
        );
    }
}

/// Test-local rotation through the token list, so the netlister
/// test pairs each direction with a different one on the other port.
trait RotateForTest {
    fn rotate_for_test(self) -> PinDirection;
}

impl RotateForTest for PinDirection {
    fn rotate_for_test(self) -> PinDirection {
        match self {
            PinDirection::Input => PinDirection::Output,
            PinDirection::Output => PinDirection::Bidirectional,
            PinDirection::Bidirectional => PinDirection::Passive,
            PinDirection::Passive => PinDirection::Power,
            PinDirection::Power => PinDirection::Input,
        }
    }
}
