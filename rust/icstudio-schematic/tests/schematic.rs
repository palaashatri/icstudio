use std::collections::BTreeMap;

use icstudio_connectivity::Terminal;
use icstudio_netlist::{DeviceKind, SpiceWriter};
use icstudio_pdk::DevicePackage;
use icstudio_schematic::{Instance, NetMerge, Schematic, netlist};

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn mosfet(name: &str, model: &str, terminals: &[&str], parameters: &[(&str, &str)]) -> Instance {
    let mut instance =
        Instance::primitive(name, DeviceKind::Mosfet, nets(terminals), model).unwrap();
    for (key, value) in parameters {
        instance = instance.with_parameter(*key, *value).unwrap();
    }
    instance
}

fn resistor(name: &str, terminals: &[&str], value: &str) -> Instance {
    Instance::primitive(name, DeviceKind::Resistor, nets(terminals), value).unwrap()
}

/// CMOS inverter: parameters `w`/`l` are referenced by both devices.
fn inverter() -> Schematic {
    Schematic::new("inv")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap()
        .with_parameter("w", "1u")
        .unwrap()
        .with_parameter("l", "0.15u")
        .unwrap()
        .with_instance(mosfet(
            "MP",
            "pmos",
            &["out", "in", "vdd", "vdd"],
            &[("w", "w"), ("l", "l")],
        ))
        .unwrap()
        .with_instance(mosfet(
            "MN",
            "nmos",
            &["out", "in", "vss", "vss"],
            &[("w", "w"), ("l", "l")],
        ))
        .unwrap()
}

/// Top-level cell instantiating the inverter, optionally overriding `w`.
fn top_with_inverter(override_w: Option<&str>) -> Schematic {
    let mut instance =
        Instance::subcircuit("X1", "inv", nets(&["in", "out", "vdd", "vss"])).unwrap();
    if let Some(w) = override_w {
        instance = instance.with_parameter("w", w).unwrap();
    }
    Schematic::new("top")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("vss")
        .unwrap()
        .with_parameter("w", "9u")
        .unwrap()
        .with_instance(instance)
        .unwrap()
}

/// Two resistors around an internal net `mid`.
fn divider() -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(resistor("R1", &["in", "mid"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["mid", "out"], "2k"))
        .unwrap()
}

#[test]
fn inverter_parameters_substitute_into_devices() {
    let flattened = netlist(&inverter(), &BTreeMap::new()).unwrap();
    assert_eq!(flattened.top(), "inv");
    let circuit = flattened.circuits().get("inv").unwrap();
    assert_eq!(
        circuit
            .ports()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["in", "out", "vdd", "vss"]
    );
    let mn = circuit.instances().get("M_MN").unwrap();
    assert_eq!(mn.kind, DeviceKind::Mosfet);
    assert_eq!(mn.terminals, ["out", "in", "vss", "vss"]);
    assert_eq!(mn.model_or_value, "nmos");
    assert_eq!(mn.parameters.get("w").map(String::as_str), Some("1u"));
    assert_eq!(mn.parameters.get("l").map(String::as_str), Some("0.15u"));
    let expected = "\
* ICStudio flattened netlist inv
.subckt inv in out vdd vss
M_MN out in vss vss nmos l=0.15u w=1u ; kind=mosfet
M_MP out in vdd vdd pmos l=0.15u w=1u ; kind=mosfet
.ends inv
";
    assert_eq!(SpiceWriter::canonical_text(&flattened).unwrap(), expected);
}

#[test]
fn hierarchy_flattens_with_parameter_override() {
    let mut library = BTreeMap::new();
    library.insert("inv".to_string(), inverter());

    let flattened = netlist(&top_with_inverter(Some("4u")), &library).unwrap();
    let circuit = flattened.circuits().get("top").unwrap();
    assert_eq!(circuit.instances().len(), 2);
    let mn = circuit.instances().get("M_X1/MN").unwrap();
    assert_eq!(mn.parameters.get("w").map(String::as_str), Some("4u"));
    assert_eq!(mn.parameters.get("l").map(String::as_str), Some("0.15u"));
    assert_eq!(mn.terminals, ["out", "in", "vss", "vss"]);

    // Without an instance override the child's declared default replaces the
    // inherited parent value (`9u`).
    let flattened = netlist(&top_with_inverter(None), &library).unwrap();
    let mn = flattened
        .circuits()
        .get("top")
        .unwrap()
        .instances()
        .get("M_X1/MN")
        .unwrap();
    assert_eq!(mn.parameters.get("w").map(String::as_str), Some("1u"));
}

#[test]
fn sibling_instances_keep_distinct_internal_nets() {
    let mut library = BTreeMap::new();
    library.insert("divider".to_string(), divider());
    let top = Schematic::new("top")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(Instance::subcircuit("X1", "divider", nets(&["in", "out"])).unwrap())
        .unwrap()
        .with_instance(Instance::subcircuit("X2", "divider", nets(&["in", "out"])).unwrap())
        .unwrap();
    let flattened = netlist(&top, &library).unwrap();
    let net_names: Vec<&str> = flattened
        .circuits()
        .get("top")
        .unwrap()
        .nets()
        .iter()
        .map(String::as_str)
        .collect();
    assert!(net_names.contains(&"in"));
    assert!(net_names.contains(&"out"));
    assert!(net_names.contains(&"X1/mid"));
    assert!(net_names.contains(&"X2/mid"));
    assert!(!net_names.contains(&"mid"));
}

#[test]
fn net_mangling_escapes_separators_to_avoid_collisions() {
    let mut library = BTreeMap::new();
    library.insert("divider".to_string(), divider());
    // The top port is literally named like X1's internal net.
    let top = Schematic::new("top")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("X1/mid")
        .unwrap()
        .with_instance(Instance::subcircuit("X1", "divider", nets(&["in", "out"])).unwrap())
        .unwrap();
    let flattened = netlist(&top, &library).unwrap();
    let circuit = flattened.circuits().get("top").unwrap();
    assert!(circuit.nets().contains("X1%2Fmid"));
    assert!(circuit.nets().contains("X1/mid"));
}

#[test]
fn hierarchy_cycles_name_the_path() {
    let mut library = BTreeMap::new();
    library.insert(
        "loop".to_string(),
        Schematic::new("loop")
            .unwrap()
            .with_port("a")
            .unwrap()
            .with_instance(Instance::subcircuit("X1", "loop", nets(&["a"])).unwrap())
            .unwrap(),
    );
    let top = Schematic::new("top")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_instance(Instance::subcircuit("X1", "loop", nets(&["a"])).unwrap())
        .unwrap();
    let error = netlist(&top, &library).unwrap_err();
    assert!(error.0.contains("cycle"), "{}", error.0);
    assert!(error.0.contains("X1/X1"), "{}", error.0);
    assert!(error.0.contains("loop -> loop"), "{}", error.0);
}

#[test]
fn missing_master_is_reported() {
    let top = Schematic::new("top")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_instance(Instance::subcircuit("X1", "nope", nets(&["a"])).unwrap())
        .unwrap();
    let error = netlist(&top, &BTreeMap::new()).unwrap_err();
    assert!(error.0.contains("'nope'"), "{}", error.0);
    assert!(error.0.contains("X1"), "{}", error.0);
    assert!(error.0.contains("not in the library"), "{}", error.0);
}

#[test]
fn subcircuit_terminal_count_must_match_master_ports() {
    let mut library = BTreeMap::new();
    library.insert("inv".to_string(), inverter());
    let top = Schematic::new("top")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_instance(Instance::subcircuit("X1", "inv", nets(&["a"])).unwrap())
        .unwrap();
    let error = netlist(&top, &library).unwrap_err();
    assert!(error.0.contains("1 terminals"), "{}", error.0);
    assert!(error.0.contains("4 ports"), "{}", error.0);
}

#[test]
fn parameter_reference_cycles_are_rejected() {
    let top = Schematic::new("top")
        .unwrap()
        .with_port("p")
        .unwrap()
        .with_parameter("a", "b")
        .unwrap()
        .with_parameter("b", "a")
        .unwrap()
        .with_instance(resistor("R1", &["p", "p"], "a"))
        .unwrap();
    let error = netlist(&top, &BTreeMap::new()).unwrap_err();
    assert!(error.0.contains("parameter reference cycle"), "{}", error.0);
}

#[test]
fn only_exact_parameter_references_are_substituted() {
    let top = Schematic::new("top")
        .unwrap()
        .with_port("p")
        .unwrap()
        .with_parameter("w", "1u")
        .unwrap()
        .with_instance(resistor("R1", &["p", "p"], "w*2"))
        .unwrap();
    let flattened = netlist(&top, &BTreeMap::new()).unwrap();
    let r1 = flattened
        .circuits()
        .get("top")
        .unwrap()
        .instances()
        .get("R_R1")
        .unwrap();
    assert_eq!(r1.model_or_value, "w*2");
}

#[test]
fn connectivity_merges_nets_with_union_find() {
    let schematic = Schematic::new("s")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_instance(resistor("R1", &["in", "b"], "1k"))
        .unwrap()
        .with_instance(resistor("R2", &["c", "d"], "2k"))
        .unwrap();
    let terminal = |instance: &str, pin: &str| Terminal {
        instance: instance.to_string(),
        pin: pin.to_string(),
    };

    let unmerged = schematic.connectivity(&[]).unwrap();
    assert_eq!(unmerged.len(), 4);
    assert!(
        !schematic
            .are_connected(&[], &terminal("R1", "1"), &terminal("R2", "0"))
            .unwrap()
    );

    let merge = [NetMerge::new("b", "c")];
    let merged = schematic.connectivity(&merge).unwrap();
    assert_eq!(merged.len(), 3);
    let node = merged.iter().find(|net| net.name == "b").unwrap();
    assert_eq!(
        node.terminals,
        vec![terminal("R1", "1"), terminal("R2", "0")]
    );
    assert!(
        schematic
            .are_connected(&merge, &terminal("R1", "1"), &terminal("R2", "0"))
            .unwrap()
    );
}

#[test]
fn connectivity_rejects_unknown_merges_and_terminals() {
    let schematic = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap();
    let error = schematic
        .connectivity(&[NetMerge::new("a", "zzz")])
        .unwrap_err();
    assert!(error.0.contains("zzz"), "{}", error.0);
    let terminal = |pin: &str| Terminal {
        instance: "R1".to_string(),
        pin: pin.to_string(),
    };
    assert!(
        schematic
            .are_connected(&[], &terminal("9"), &terminal("0"))
            .is_err()
    );
    assert!(
        schematic
            .are_connected(
                &[],
                &Terminal {
                    instance: "nope".to_string(),
                    pin: "0".to_string(),
                },
                &terminal("0"),
            )
            .is_err()
    );
}

#[test]
fn names_follow_the_netlist_contract() {
    assert!(Schematic::new("").is_err());
    assert!(Schematic::new("bad name").is_err());
    assert!(Schematic::new("tab\tname").is_err());
    assert!(Schematic::new("a".repeat(128)).is_ok());
    assert!(Schematic::new("a".repeat(129)).is_err());

    let base = Schematic::new("s").unwrap();
    assert!(base.clone().with_port("").is_err());
    assert!(base.clone().with_port("p p").is_err());
    assert!(base.clone().with_port("p").unwrap().with_port("p").is_err());
    assert!(
        base.with_parameter("w", "1u")
            .unwrap()
            .with_parameter("w", "2u")
            .is_err()
    );
}

#[test]
fn primitive_instances_require_spice_terminal_counts() {
    assert!(Instance::primitive("M1", DeviceKind::Mosfet, nets(&["a", "b"]), "nmos").is_err());
    assert!(Instance::primitive("R1", DeviceKind::Resistor, nets(&["a"]), "1k").is_err());
    assert!(Instance::primitive("R1", DeviceKind::Resistor, nets(&["a", "b"]), "1k").is_ok());
    assert!(
        Instance::primitive(
            "M1",
            DeviceKind::Mosfet,
            nets(&["d", "g", "s", "b"]),
            "nmos"
        )
        .is_ok()
    );
    assert!(Instance::primitive("X1", DeviceKind::Subcircuit, nets(&["a"]), "inv").is_err());
}

#[test]
fn duplicate_instance_names_are_rejected() {
    let first = resistor("R1", &["a", "b"], "1k");
    let schematic = Schematic::new("s")
        .unwrap()
        .with_instance(first.clone())
        .unwrap();
    let error = schematic.with_instance(first).unwrap_err();
    assert!(error.0.contains("already exists"), "{}", error.0);
}

#[test]
fn bind_package_returns_a_bound_copy() {
    let package = DevicePackage::sky130_style();
    let schematic = Schematic::new("inv")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(mosfet("MN", "nmos", &["out", "out", "0", "0"], &[]))
        .unwrap();
    let bound = schematic.bind_package(&package).unwrap();
    assert_eq!(bound.name(), "inv");
    assert_eq!(bound.ports(), ["out"]);
    assert_eq!(bound.instances().len(), 1);
    // The receiver is untouched.
    assert!(schematic.instances()["MN"].parameters().is_empty());
}

#[test]
fn bind_package_applies_device_defaults() {
    let package = DevicePackage::sky130_style();
    let bound = Schematic::new("inv")
        .unwrap()
        .with_instance(mosfet("MN", "nmos", &["out", "in", "0", "0"], &[]))
        .unwrap()
        .bind_package(&package)
        .unwrap();
    let parameters = bound.instances()["MN"].parameters();
    assert_eq!(parameters.get("w").map(String::as_str), Some("1u"));
    assert_eq!(parameters.get("l").map(String::as_str), Some("0.15u"));
}

#[test]
fn bind_package_instance_parameters_win() {
    let package = DevicePackage::sky130_style();
    let bound = Schematic::new("inv")
        .unwrap()
        .with_instance(mosfet(
            "MN",
            "nmos",
            &["out", "in", "0", "0"],
            &[("w", "4u")],
        ))
        .unwrap()
        .bind_package(&package)
        .unwrap();
    let parameters = bound.instances()["MN"].parameters();
    assert_eq!(parameters.get("w").map(String::as_str), Some("4u"));
    assert_eq!(parameters.get("l").map(String::as_str), Some("0.15u"));
}

#[test]
fn bind_package_rejects_an_unknown_model_naming_the_instance() {
    let package = DevicePackage::sky130_style();
    let error = Schematic::new("inv")
        .unwrap()
        .with_instance(mosfet("MN", "nope", &["out", "in", "0", "0"], &[]))
        .unwrap()
        .bind_package(&package)
        .unwrap_err();
    assert!(error.0.contains("MN"), "{}", error.0);
    assert!(error.0.contains("nope"), "{}", error.0);
}

#[test]
fn bind_package_rejects_an_arity_mismatch_naming_the_instance() {
    let package = DevicePackage::sky130_style();
    // A resistor has two terminals; the `nmos` device has four pins.
    let error = Schematic::new("inv")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "nmos"))
        .unwrap()
        .bind_package(&package)
        .unwrap_err();
    assert!(error.0.contains("R1"), "{}", error.0);
    assert!(error.0.contains("2 terminals"), "{}", error.0);
    assert!(error.0.contains("4 pins"), "{}", error.0);
}

#[test]
fn bind_package_skips_subcircuits() {
    let package = DevicePackage::sky130_style();
    let schematic = Schematic::new("top")
        .unwrap()
        .with_instance(Instance::subcircuit("X1", "inv", nets(&["a", "b"])).unwrap())
        .unwrap();
    let bound = schematic.bind_package(&package).unwrap();
    assert_eq!(bound, schematic);
}

#[test]
fn two_level_hierarchy_preserves_global_ground_and_global_nets_without_prefixing() {
    // Leaf subcircuit references reserved ground `0`, case-insensitive `GND!`,
    // and global rail `vdd!`, alongside a strictly local net `mid`. None of
    // those globals are formal ports of the leaf or mid-level subcircuit.
    let leaf = Schematic::new("leaf_inv")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_port("y")
        .unwrap()
        .with_instance(mosfet("MP1", "pmos", &["mid", "a", "vdd!", "vdd!"], &[]))
        .unwrap()
        .with_instance(mosfet("MN1", "nmos", &["mid", "a", "0", "0"], &[]))
        .unwrap()
        .with_instance(mosfet("MN2", "nmos", &["y", "mid", "GND!", "gnd!"], &[]))
        .unwrap();

    // Mid-level hierarchy instantiates the leaf and connects `vdd!` / `gnd!`
    // to another leaf subcircuit's ports as well.
    let mid = Schematic::new("mid_stage")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(Instance::subcircuit("XLEAF", "leaf_inv", nets(&["in", "out"])).unwrap())
        .unwrap()
        .with_instance(resistor("RLOAD", &["out", "vdd!"], "10k"))
        .unwrap();

    let top = Schematic::new("top")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_instance(Instance::subcircuit("XMID", "mid_stage", nets(&["in", "out"])).unwrap())
        .unwrap();

    let mut library = BTreeMap::new();
    library.insert("leaf_inv".to_string(), leaf);
    library.insert("mid_stage".to_string(), mid);

    let flat = netlist(&top, &library).unwrap();
    let canonical = SpiceWriter::canonical_text(&flat).unwrap();
    let top_circuit = &flat.circuits()["top"];

    assert_eq!(
        top_circuit.instances()["M_XMID/XLEAF/MP1"].terminals,
        nets(&["XMID/XLEAF/mid", "in", "vdd!", "vdd!"])
    );
    assert_eq!(
        top_circuit.instances()["M_XMID/XLEAF/MN1"].terminals,
        nets(&["XMID/XLEAF/mid", "in", "0", "0"])
    );
    assert_eq!(
        top_circuit.instances()["M_XMID/XLEAF/MN2"].terminals,
        nets(&["out", "XMID/XLEAF/mid", "0", "0"])
    );
    assert_eq!(
        top_circuit.instances()["R_XMID/RLOAD"].terminals,
        nets(&["out", "vdd!"])
    );
    assert!(
        !canonical.contains("XMID/0")
            && !canonical.contains("XMID/XLEAF/0")
            && !canonical.contains("XMID/vdd!")
            && !canonical.contains("XMID/XLEAF/vdd!")
            && !canonical.contains("XMID/XLEAF/GND!")
            && !canonical.contains("XMID/XLEAF/gnd!"),
        "global ground/nets must never be path-prefixed:\n{canonical}"
    );

    // Formal port binding takes precedence if a subcircuit explicitly declares
    // a global-style name as one of its ports.
    let explicit_port_child = Schematic::new("explicit_port")
        .unwrap()
        .with_port("vdd!")
        .unwrap()
        .with_port("y")
        .unwrap()
        .with_instance(resistor("R1", &["y", "vdd!"], "1k"))
        .unwrap();
    let explicit_top = Schematic::new("top")
        .unwrap()
        .with_port("rail_a")
        .unwrap()
        .with_port("y")
        .unwrap()
        .with_instance(
            Instance::subcircuit("XPORT", "explicit_port", nets(&["rail_a", "y"])).unwrap(),
        )
        .unwrap();
    let mut explicit_lib = BTreeMap::new();
    explicit_lib.insert("explicit_port".to_string(), explicit_port_child);
    let explicit_flat = netlist(&explicit_top, &explicit_lib).unwrap();
    assert_eq!(
        explicit_flat.circuits()["top"].instances()["R_XPORT/R1"].terminals,
        nets(&["y", "rail_a"])
    );
}
