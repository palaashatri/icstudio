//! Bus and bit-select net references: validation, expansion, mangling, codec.

use std::collections::BTreeMap;

use icstudio_netlist::{DeviceKind, SpiceParser, SpiceWriter};
use icstudio_schematic::{Instance, NetRef, Schematic, SchematicCodec, netlist};

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn resistor(name: &str, terminals: &[&str], value: &str) -> Instance {
    Instance::primitive(name, DeviceKind::Resistor, nets(terminals), value).unwrap()
}

fn mosfet(name: &str, model: &str, terminals: Vec<String>) -> Instance {
    Instance::primitive(name, DeviceKind::Mosfet, terminals, model).unwrap()
}

/// A 4-bit inverter-by-bus: one CMOS inverter per bit of `in[3:0]`/`out[3:0]`.
fn bus_inverter() -> Schematic {
    let mut schematic = Schematic::new("invbus")
        .unwrap()
        .with_port("in[3:0]")
        .unwrap()
        .with_port("out[3:0]")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap();
    for index in 0..=3u8 {
        let drain = format!("out[{index}]");
        let gate = format!("in[{index}]");
        schematic = schematic
            .with_instance(mosfet(
                &format!("MP{index}"),
                "pmos",
                nets(&[&drain, &gate, "vdd", "vdd"]),
            ))
            .unwrap()
            .with_instance(mosfet(
                &format!("MN{index}"),
                "nmos",
                nets(&[&drain, &gate, "vss", "vss"]),
            ))
            .unwrap();
    }
    schematic
}

fn library() -> BTreeMap<String, Schematic> {
    let mut library = BTreeMap::new();
    library.insert("invbus".to_string(), bus_inverter());
    library
}

#[test]
fn bus_port_expands_in_canonical_spice_text() {
    let top = Schematic::new("top")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("clk")
        .unwrap()
        .with_instance(resistor("R1", &["data[1]", "clk"], "1k"))
        .unwrap();
    let flattened = netlist(&top, &BTreeMap::new()).unwrap();
    let circuit = flattened.circuits().get("top").unwrap();
    assert_eq!(
        circuit.ports(),
        [
            "data%5B3%5D",
            "data%5B2%5D",
            "data%5B1%5D",
            "data%5B0%5D",
            "clk"
        ]
    );
    let expected = "\
* ICStudio flattened netlist top
.subckt top data%5B3%5D data%5B2%5D data%5B1%5D data%5B0%5D clk
R_R1 data%5B1%5D clk 1k ; kind=resistor
.ends top
";
    assert_eq!(SpiceWriter::canonical_text(&flattened).unwrap(), expected);
}

#[test]
fn bit_select_connects_only_that_bit() {
    // A primitive (scalar) terminal assigned a bus bit connects that bit only.
    let top = Schematic::new("top")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("clk")
        .unwrap()
        .with_instance(resistor("R1", &["data[1]", "clk"], "1k"))
        .unwrap();
    let flattened = netlist(&top, &BTreeMap::new()).unwrap();
    let r1 = flattened
        .circuits()
        .get("top")
        .unwrap()
        .instances()
        .get("R_R1")
        .unwrap();
    assert_eq!(r1.terminals, ["data%5B1%5D", "clk"]);

    // A scalar subcircuit port assigned a bus bit in the parent binds that
    // bit only: the child's internal resistor lands on `data[2]`.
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
        .with_port("data[3:0]")
        .unwrap()
        .with_port("y")
        .unwrap()
        .with_instance(Instance::subcircuit("X1", "divider", nets(&["data[2]", "y"])).unwrap())
        .unwrap();
    let flattened = netlist(&top, &library).unwrap();
    let r1 = flattened
        .circuits()
        .get("top")
        .unwrap()
        .instances()
        .get("R_X1/R1")
        .unwrap();
    assert_eq!(r1.terminals, ["data%5B2%5D", "y"]);
}

#[test]
fn ascending_ranges_normalize_to_descending_bits() {
    assert_eq!(NetRef::parse("data[0:3]").unwrap().to_string(), "data[3:0]");
    assert_eq!(
        NetRef::parse("data[0:3]").unwrap().bits(),
        ["data[3]", "data[2]", "data[1]", "data[0]"]
    );
    assert_eq!(NetRef::parse("data[3:0]").unwrap().width(), 4);
    assert_eq!(NetRef::parse("data[2]").unwrap().bits(), ["data[2]"]);

    // Stored verbatim, expanded normalized.
    let top = Schematic::new("top")
        .unwrap()
        .with_port("data[0:3]")
        .unwrap()
        .with_instance(resistor("R1", &["data[0]", "data[3]"], "1k"))
        .unwrap();
    assert_eq!(top.ports(), ["data[0:3]"]);
    let flattened = netlist(&top, &BTreeMap::new()).unwrap();
    let circuit = flattened.circuits().get("top").unwrap();
    assert_eq!(
        circuit.ports(),
        ["data%5B3%5D", "data%5B2%5D", "data%5B1%5D", "data%5B0%5D"]
    );
    let r1 = circuit.instances().get("R_R1").unwrap();
    assert_eq!(r1.terminals, ["data%5B0%5D", "data%5B3%5D"]);
}

#[test]
fn width_mismatch_names_both_widths() {
    let top = Schematic::new("top")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("out[3:0]")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap()
        .with_instance(
            Instance::subcircuit(
                "X1",
                "invbus",
                nets(&["data[1:0]", "out[3:0]", "vdd", "vss"]),
            )
            .unwrap(),
        )
        .unwrap();
    // The parent schematic itself is valid; the mismatch is against the master.
    top.validate().unwrap();
    let error = netlist(&top, &library()).unwrap_err();
    assert!(error.0.contains("width mismatch"), "{}", error.0);
    assert!(error.0.contains("width 4"), "{}", error.0);
    assert!(error.0.contains("width 2"), "{}", error.0);
    assert!(error.0.contains("X1"), "{}", error.0);
    assert!(error.0.contains("in[3:0]"), "{}", error.0);
    assert!(error.0.contains("data[1:0]"), "{}", error.0);
}

#[test]
fn scalar_and_bus_with_same_base_collide() {
    let schematic = Schematic::new("s")
        .unwrap()
        .with_port("data")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap();
    let error = schematic.validate().unwrap_err();
    assert!(error.0.contains("scalar"), "{}", error.0);
    assert!(error.0.contains("bus"), "{}", error.0);
    assert!(error.0.contains("'data'"), "{}", error.0);
    assert!(error.0.contains("data[3:0]"), "{}", error.0);
    // Netlisting surfaces the same validation error.
    let error = netlist(&schematic, &BTreeMap::new()).unwrap_err();
    assert!(error.0.contains("scalar"), "{}", error.0);

    // A scalar instance terminal also collides with a declared bus port.
    let schematic = Schematic::new("s")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_instance(resistor("R1", &["data", "x"], "1k"))
        .unwrap();
    let error = schematic.validate().unwrap_err();
    assert!(error.0.contains("R1"), "{}", error.0);
    assert!(error.0.contains("scalar"), "{}", error.0);
    assert!(error.0.contains("bus"), "{}", error.0);
}

#[test]
fn out_of_range_bit_select_names_instance_and_terminal() {
    let schematic = Schematic::new("s")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_instance(resistor("R1", &["data[4]", "x"], "1k"))
        .unwrap();
    let error = schematic.validate().unwrap_err();
    assert!(error.0.contains("R1"), "{}", error.0);
    assert!(error.0.contains("data[4]"), "{}", error.0);
    assert!(error.0.contains("bit 4"), "{}", error.0);
    assert!(error.0.contains("data[3:0]"), "{}", error.0);
    let error = netlist(&schematic, &BTreeMap::new()).unwrap_err();
    assert!(error.0.contains("R1"), "{}", error.0);
    assert!(error.0.contains("data[4]"), "{}", error.0);
}

#[test]
fn bus_names_round_trip_through_the_v1_codec() {
    let schematic = Schematic::new("buscell")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("sel[1]")
        .unwrap()
        .with_instance(
            Instance::subcircuit(
                "X1",
                "invbus",
                nets(&["data[0:3]", "data[3:0]", "vdd", "vss"]),
            )
            .unwrap(),
        )
        .unwrap()
        .with_instance(resistor("R1", &["data[2]", "x[foo]"], "1k"))
        .unwrap();
    let text = SchematicCodec::serialize(&schematic).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t1\n"), "{text}");
    assert!(text.contains("port\tdata[3:0]\n"), "{text}");
    assert!(text.contains("port\tsel[1]\n"), "{text}");
    assert!(
        text.contains("instance\tX1\tsubckt:invbus\tdata[0:3],data[3:0],vdd,vss\t\t\n"),
        "{text}"
    );
    assert!(
        text.contains("instance\tR1\tprimitive:resistor\tdata[2],x[foo]\t1k\t")
            || text.contains("data[2],x[foo]"),
        "{text}"
    );
    let decoded = SchematicCodec::deserialize(&text).unwrap();
    assert_eq!(decoded, schematic);
    // Stored spellings are unchanged by the round trip.
    assert_eq!(decoded.ports(), ["data[3:0]", "sel[1]"]);
    assert_eq!(decoded.instances()["X1"].terminals()[0], "data[0:3]");
}

#[test]
fn malformed_and_out_of_range_references_are_rejected() {
    let base = Schematic::new("s").unwrap();
    for bad in [
        "data[256]",
        "data[256:0]",
        "data[0:256]",
        "data[3:]",
        "data[:0]",
        "data[3:0:1]",
        "[3:0]",
        "data[-1]",
        "data[999999999999999999999]",
    ] {
        assert!(base.clone().with_port(bad).is_err(), "port '{bad}'");
        assert!(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&[bad, "x"]), "1k").is_err(),
            "terminal '{bad}'"
        );
    }
    // Boundary indices are accepted.
    assert!(base.clone().with_port("data[255:0]").is_ok());
    assert!(base.clone().with_port("data[0]").is_ok());
    assert_eq!(NetRef::parse("data[255:0]").unwrap().width(), 256);

    // A bus reference cannot bind a single primitive terminal.
    let error = Instance::primitive("R1", DeviceKind::Resistor, nets(&["data[3:0]", "x"]), "1k")
        .unwrap_err();
    assert!(error.0.contains("R1"), "{}", error.0);
    assert!(error.0.contains("data[3:0]"), "{}", error.0);
}

#[test]
fn bracket_scalars_do_not_collide_with_expanded_bus_bits() {
    // Scalar names containing brackets (not reserved bus syntax) are
    // percent-encoded, so they cannot collide with expanded bus bits.
    let top = Schematic::new("top")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("data[foo]")
        .unwrap()
        .with_port("data[3]x")
        .unwrap()
        .with_instance(resistor("R1", &["data[foo]", "data[3]x"], "1k"))
        .unwrap();
    let flattened = netlist(&top, &BTreeMap::new()).unwrap();
    let circuit = flattened.circuits().get("top").unwrap();
    assert!(
        circuit.nets().contains("data%5B3%5D"),
        "{:?}",
        circuit.nets()
    );
    assert!(
        circuit.nets().contains("data%5Bfoo%5D"),
        "{:?}",
        circuit.nets()
    );
    assert!(
        circuit.nets().contains("data%5B3%5Dx"),
        "{:?}",
        circuit.nets()
    );
    assert_eq!(circuit.ports().len(), 6);
}

#[test]
fn four_bit_bus_inverter_netlists_end_to_end() {
    // The parent drives the bus with an ascending range; normalization pairs
    // bits by index, so `in[0]` in the child is `in[0]` at the top.
    let top = Schematic::new("topbus")
        .unwrap()
        .with_port("in[3:0]")
        .unwrap()
        .with_port("out[3:0]")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap()
        .with_instance(
            Instance::subcircuit("X1", "invbus", nets(&["in[0:3]", "out[3:0]", "vdd", "vss"]))
                .unwrap(),
        )
        .unwrap();
    let flattened = netlist(&top, &library()).unwrap();
    assert_eq!(flattened.top(), "topbus");
    let circuit = flattened.circuits().get("topbus").unwrap();
    assert_eq!(circuit.instances().len(), 8);
    assert_eq!(
        circuit.ports(),
        [
            "in%5B3%5D",
            "in%5B2%5D",
            "in%5B1%5D",
            "in%5B0%5D",
            "out%5B3%5D",
            "out%5B2%5D",
            "out%5B1%5D",
            "out%5B0%5D",
            "vdd",
            "vss"
        ]
    );
    let mn0 = circuit.instances().get("M_X1/MN0").unwrap();
    assert_eq!(mn0.terminals, ["out%5B0%5D", "in%5B0%5D", "vss", "vss"]);
    let mp3 = circuit.instances().get("M_X1/MP3").unwrap();
    assert_eq!(mp3.terminals, ["out%5B3%5D", "in%5B3%5D", "vdd", "vdd"]);

    // The canonical text re-parses through SpiceParser as the same circuit.
    // Two canonical-writer spellings need bridging for the bounded parser:
    // its `*` title comment (the parser takes the first non-directive line
    // as an untitled title) and the `; kind=...` device annotation (not a
    // parameter). Present the title bare and drop the annotations.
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
    assert_eq!(reparsed.top(), "topbus");
    let reparsed_circuit = reparsed.circuits().get("topbus").unwrap();
    assert_eq!(reparsed_circuit.ports(), circuit.ports());
    assert_eq!(reparsed_circuit.instances().len(), 8);
    assert_eq!(
        reparsed_circuit.instances()["M_X1/MN0"].terminals,
        mn0.terminals
    );
}
