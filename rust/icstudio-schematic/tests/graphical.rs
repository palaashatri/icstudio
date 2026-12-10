//! Graphical wires, net labels, and instance positions: IR validation,
//! the v1/v2 codec, netlister connectivity, and patch operations.

use std::collections::BTreeMap;

use icstudio_connectivity::Terminal;
use icstudio_netlist::{DeviceKind, SpiceParser, SpiceWriter};
use icstudio_schematic::{
    Instance, MAX_WIRE_VIA_POINTS, NetLabel, PatchOp, PinRef, Schematic, SchematicCodec,
    SchematicPatch, Wire, netlist,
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
