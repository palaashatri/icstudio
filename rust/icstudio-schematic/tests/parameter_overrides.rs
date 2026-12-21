//! `Schematic::with_overridden_parameters`: run-only schematic parameter
//! overrides rebuilt through the public builders.

use std::collections::BTreeMap;

use icstudio_netlist::DeviceKind;
use icstudio_schematic::{Instance, NetLabel, Orientation, PinDirection, PinRef, Schematic, Wire};

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn pin(instance: &str, pin: usize) -> PinRef {
    PinRef {
        instance: instance.to_string(),
        pin,
    }
}

/// A divider whose resistor values come from the `rval`/`r2val` schematic
/// parameters, carrying every kind of graphical data the rebuild copies:
/// port directions, positions, orientations, a wire with a via point, and
/// a net label.
fn parameterized_divider() -> Schematic {
    Schematic::new("divider")
        .unwrap()
        .with_revision(7)
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port_direction("in", PinDirection::Input)
        .unwrap()
        .with_port_direction("out", PinDirection::Output)
        .unwrap()
        .with_parameter("rval", "1k")
        .unwrap()
        .with_parameter("r2val", "1k")
        .unwrap()
        .with_instance(
            Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", ""]), "rval").unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["", "out"]), "r2val").unwrap(),
        )
        .unwrap()
        .with_position("R1", (100, 50))
        .unwrap()
        .with_position("R2", (200, 50))
        .unwrap()
        .with_orientation("R1", Orientation::R90)
        .unwrap()
        .with_orientation("R2", Orientation::MX)
        .unwrap()
        .with_wire(Wire {
            from: pin("R1", 1),
            to: pin("R2", 0),
            via: vec![(150, 50)],
        })
        .unwrap()
        .with_label(NetLabel::new("out", (250, 100)).unwrap())
        .unwrap()
}

fn overrides(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

#[test]
fn override_replaces_declared_parameter_and_preserves_everything_else() {
    let original = parameterized_divider();
    original.validate().unwrap();

    let overridden = original
        .with_overridden_parameters(&overrides(&[("rval", "2k")]))
        .unwrap();

    // The declared value is replaced; the other declared parameter and
    // the undeclared-name slot are as expected.
    assert_eq!(
        overridden.parameters().get("rval").map(String::as_str),
        Some("2k")
    );
    assert_eq!(
        overridden.parameters().get("r2val").map(String::as_str),
        Some("1k")
    );

    // Everything the rebuild copies is preserved identically.
    assert_eq!(overridden.name(), original.name());
    assert_eq!(overridden.revision(), original.revision());
    assert_eq!(overridden.ports(), original.ports());
    assert_eq!(overridden.port_directions(), original.port_directions());
    assert_eq!(overridden.port_direction("in"), PinDirection::Input);
    assert_eq!(overridden.port_direction("out"), PinDirection::Output);
    assert_eq!(overridden.instances(), original.instances());
    assert_eq!(overridden.positions(), original.positions());
    assert_eq!(overridden.orientations(), original.orientations());
    assert_eq!(overridden.wires(), original.wires());
    assert_eq!(overridden.labels(), original.labels());

    // The receiver is untouched.
    assert_eq!(
        original.parameters().get("rval").map(String::as_str),
        Some("1k")
    );
    assert_eq!(original.parameters().len(), 2);
}

#[test]
fn override_adds_an_undeclared_parameter() {
    let original = parameterized_divider();

    let overridden = original
        .with_overridden_parameters(&overrides(&[("unused", "7k")]))
        .unwrap();

    // A name the schematic does not declare is added, matching
    // `with_parameter` semantics; declared values are unchanged.
    assert_eq!(
        overridden.parameters().get("unused").map(String::as_str),
        Some("7k")
    );
    assert_eq!(
        overridden.parameters().get("rval").map(String::as_str),
        Some("1k")
    );
    assert!(!original.parameters().contains_key("unused"));
}

#[test]
fn empty_overrides_return_a_clone_equivalent_schematic() {
    let original = parameterized_divider();

    let cloned = original
        .with_overridden_parameters(&BTreeMap::new())
        .unwrap();

    assert_eq!(cloned, original);
}

#[test]
fn invalid_override_names_and_values_are_rejected_by_name() {
    let original = parameterized_divider();

    let error = original
        .with_overridden_parameters(&overrides(&[("my param", "1k")]))
        .unwrap_err();
    assert!(error.0.contains("my param"), "{}", error.0);

    let error = original
        .with_overridden_parameters(&overrides(&[("rval", "")]))
        .unwrap_err();
    assert!(error.0.contains("rval"), "{}", error.0);
}

#[test]
fn validation_errors_propagate_from_the_rebuilt_schematic() {
    // Builders defer existence checks to `validate`, so this schematic
    // (a position for an instance that does not exist) can be built but
    // not validated; the rebuild must surface that failure.
    let dangling = Schematic::new("dangling")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "0"]), "1k").unwrap(),
        )
        .unwrap()
        .with_position("ghost", (100, 50))
        .unwrap();
    assert!(dangling.validate().is_err());

    let error = dangling
        .with_overridden_parameters(&overrides(&[("rval", "2k")]))
        .unwrap_err();
    assert!(error.0.contains("ghost"), "{}", error.0);
}
