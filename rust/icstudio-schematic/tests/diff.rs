//! Semantic schematic diffs: instances, parameters, and ports.

use icstudio_schematic::{DeviceKind, Instance, Schematic, SchematicDiff};

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn base() -> Schematic {
    Schematic::new("amp")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_parameter("gain", "10")
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                .unwrap()
                .with_parameter("w", "1u")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive(
                "M1",
                DeviceKind::Mosfet,
                nets(&["out", "in", "0", "0"]),
                "nmos",
            )
            .unwrap()
            .with_parameter("w", "2u")
            .unwrap()
            .with_parameter("l", "0.1u")
            .unwrap(),
        )
        .unwrap()
}

/// Drops R1 and port `out`, removes `M1.l`, widens `M1.w`, raises `gain`, and
/// adds C1 and port `bias`.
fn changed() -> Schematic {
    Schematic::new("amp")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("bias")
        .unwrap()
        .with_parameter("gain", "20")
        .unwrap()
        .with_instance(
            Instance::primitive(
                "M1",
                DeviceKind::Mosfet,
                nets(&["out", "in", "0", "0"]),
                "nmos",
            )
            .unwrap()
            .with_parameter("w", "3u")
            .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("C1", DeviceKind::Capacitor, nets(&["out", "0"]), "1p").unwrap(),
        )
        .unwrap()
}

#[test]
fn diff_reports_instances_parameters_and_ports() {
    let diff = SchematicDiff::between(&base(), &changed());
    assert_eq!(diff.instances_added, ["C1"]);
    assert_eq!(diff.instances_removed, ["R1"]);
    assert!(diff.instances_changed.is_empty());
    assert_eq!(diff.ports_added, ["bias"]);
    assert_eq!(diff.ports_removed, ["out"]);
    assert_eq!(diff.parameters_changed.len(), 3);
    let gain = &diff.parameters_changed[0];
    assert_eq!(gain.instance, "");
    assert_eq!(gain.name, "gain");
    assert_eq!(gain.old.as_deref(), Some("10"));
    assert_eq!(gain.new.as_deref(), Some("20"));
    let removed = &diff.parameters_changed[1];
    assert_eq!(removed.instance, "M1");
    assert_eq!(removed.name, "l");
    assert_eq!(removed.old.as_deref(), Some("0.1u"));
    assert_eq!(removed.new, None);
    let widened = &diff.parameters_changed[2];
    assert_eq!(widened.instance, "M1");
    assert_eq!(widened.name, "w");
    assert_eq!(widened.old.as_deref(), Some("2u"));
    assert_eq!(widened.new.as_deref(), Some("3u"));
    assert!(!diff.is_empty());
    assert_eq!(diff.len(), 7);

    // Canonical and stable.
    let again = base().diff(&changed());
    assert_eq!(diff, again);
    assert_eq!(diff.to_json(), again.to_json());
    assert_eq!(
        diff.to_json(),
        "{\"instancesAdded\":[\"C1\"],\"instancesRemoved\":[\"R1\"],\"instancesChanged\":[],\
\"parametersChanged\":[{\"instance\":\"\",\"name\":\"gain\",\"old\":\"10\",\"new\":\"20\"},\
{\"instance\":\"M1\",\"name\":\"l\",\"old\":\"0.1u\",\"new\":null},\
{\"instance\":\"M1\",\"name\":\"w\",\"old\":\"2u\",\"new\":\"3u\"}],\
\"portsAdded\":[\"bias\"],\"portsRemoved\":[\"out\"]}"
    );
    assert_eq!(
        diff.to_text(),
        "instance + C1\n\
instance - R1\n\
parameter gain: 10 -> 20\n\
parameter M1.l: 0.1u -> <absent>\n\
parameter M1.w: 2u -> 3u\n\
port + bias\n\
port - out"
    );
}

#[test]
fn diff_reports_changed_instance_content() {
    let before = Schematic::new("s")
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["a", "b"]), "1k").unwrap(),
        )
        .unwrap();
    let after = Schematic::new("s")
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["a", "b"]), "2k").unwrap(),
        )
        .unwrap();
    let diff = SchematicDiff::between(&before, &after);
    assert_eq!(diff.instances_changed, ["R1"]);
    assert!(diff.instances_added.is_empty());
    assert!(diff.parameters_changed.is_empty());
    assert!(!diff.is_empty());
}

#[test]
fn diff_ignores_revisions_and_identical_content() {
    let first = base();
    let second = base().with_revision(9);
    let diff = first.diff(&second);
    assert!(diff.is_empty());
    assert_eq!(diff.len(), 0);
    assert_eq!(
        diff.to_json(),
        "{\"instancesAdded\":[],\"instancesRemoved\":[],\"instancesChanged\":[],\
\"parametersChanged\":[],\"portsAdded\":[],\"portsRemoved\":[]}"
    );
    assert_eq!(diff.to_text(), "");
    assert!(SchematicDiff::default().is_empty());
}
