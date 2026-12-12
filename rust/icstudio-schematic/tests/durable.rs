//! Durable schematic codec, store, and semantic patch tests.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_schematic::{
    DeviceKind, Instance, Master, PatchOp, Schematic, SchematicCodec, SchematicPatch,
    SchematicStore,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-schematic-durable-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn resistor(name: &str, terminals: &[&str], value: &str) -> Instance {
    Instance::primitive(name, DeviceKind::Resistor, nets(terminals), value).unwrap()
}

fn sample() -> Schematic {
    let mosfet = Instance::primitive(
        "M1",
        DeviceKind::Mosfet,
        nets(&["d", "g", "s", "b"]),
        "nmos",
    )
    .unwrap()
    .with_parameter("w", "2u")
    .unwrap()
    .with_parameter("l", "0.15u")
    .unwrap();
    let subcircuit = Instance::subcircuit("X1", "inv", nets(&["a", "b"])).unwrap();
    Schematic::new("sample")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("out\\backslash")
        .unwrap()
        .with_parameter("w", "1u\\2")
        .unwrap()
        .with_instance(mosfet)
        .unwrap()
        .with_instance(subcircuit)
        .unwrap()
        .with_revision(7)
}

#[test]
fn codec_round_trips_every_field() {
    let original = sample();
    let text = SchematicCodec::serialize(&original).unwrap();
    assert!(text.starts_with("ICSTUDIO_SCHEMATIC\t1\n"));
    assert!(text.ends_with('\n'));
    // Backslashes are escaped, not dropped.
    assert!(text.contains("out\\\\backslash"));
    assert!(text.contains("1u\\\\2"));
    assert!(text.contains("instance\tM1\tprimitive:mosfet\td,g,s,b\tnmos\tl=0.15u;w=2u\n"));
    assert!(text.contains("instance\tX1\tsubckt:inv\ta,b\t\t\n"));
    let decoded = SchematicCodec::deserialize(&text).unwrap();
    assert_eq!(decoded, original);
    assert_eq!(decoded.revision(), 7);
}

#[test]
fn serialization_is_deterministic_and_ordered() {
    let r1 = resistor("R1", &["a", "b"], "1k");
    let r2 = resistor("R2", &["b", "0"], "2k");
    let first = Schematic::new("s")
        .unwrap()
        .with_port("p2")
        .unwrap()
        .with_port("p1")
        .unwrap()
        .with_parameter("z", "1")
        .unwrap()
        .with_parameter("a", "2")
        .unwrap()
        .with_instance(r2.clone())
        .unwrap()
        .with_instance(r1.clone())
        .unwrap();
    let second = Schematic::new("s")
        .unwrap()
        .with_port("p2")
        .unwrap()
        .with_port("p1")
        .unwrap()
        .with_parameter("a", "2")
        .unwrap()
        .with_parameter("z", "1")
        .unwrap()
        .with_instance(r1)
        .unwrap()
        .with_instance(r2)
        .unwrap();
    let text = SchematicCodec::serialize(&first).unwrap();
    assert_eq!(text, SchematicCodec::serialize(&second).unwrap());
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "ICSTUDIO_SCHEMATIC\t1");
    assert_eq!(lines[1], "schematic\ts\t0");
    // Ports keep schematic order; parameters and instances sort by name.
    assert_eq!(lines[2], "port\tp2");
    assert_eq!(lines[3], "port\tp1");
    assert_eq!(lines[4], "param\ta\t2");
    assert_eq!(lines[5], "param\tz\t1");
    assert!(lines[6].starts_with("instance\tR1\t"));
    assert!(lines[7].starts_with("instance\tR2\t"));
}

#[test]
fn codec_rejects_ambiguous_separators() {
    let comma_terminal = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a,b", "c"], "1k"))
        .unwrap();
    assert!(SchematicCodec::serialize(&comma_terminal).is_err());
    let semicolon_value = Schematic::new("s")
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["a", "b"]), "1k")
                .unwrap()
                .with_parameter("w", "1;2")
                .unwrap(),
        )
        .unwrap();
    assert!(SchematicCodec::serialize(&semicolon_value).is_err());
}

#[test]
fn store_saves_atomically_and_rejects_stale_revisions() {
    let root = unique_temp();
    let cell = Schematic::new("cell")
        .unwrap()
        .with_port("p")
        .unwrap()
        .with_instance(resistor("R1", &["p", "0"], "1k"))
        .unwrap();

    let saved = SchematicStore::save(&root, 0, &cell).unwrap();
    assert_eq!(saved.revision(), 1);
    let error = SchematicStore::save(&root, 0, &cell).unwrap_err();
    assert!(
        error.0.contains("revision conflict: expected 0, current 1"),
        "{}",
        error.0
    );
    let saved = SchematicStore::save(&root, 1, &cell).unwrap();
    assert_eq!(saved.revision(), 2);
    assert_eq!(SchematicStore::open(&root, "cell").unwrap().revision(), 2);

    SchematicStore::save(&root, 0, &Schematic::new("alpha").unwrap()).unwrap();
    assert_eq!(
        SchematicStore::list(&root).unwrap(),
        vec!["alpha".to_string(), "cell".to_string()]
    );

    assert!(SchematicStore::open(&root, "missing").is_err());
    assert!(SchematicStore::open(&root, "../escape").is_err());
    assert!(SchematicStore::save(&root, 0, &Schematic::new("bad/name").unwrap()).is_err());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn patch_applies_in_order_without_advancing_the_revision() {
    let base = Schematic::new("s")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_parameter("w", "1u")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap();
    let patch = SchematicPatch::new(vec![
        PatchOp::add_port("out").unwrap(),
        PatchOp::set_parameter("w", "2u").unwrap(),
        PatchOp::set_instance_parameter("R1", "w", "3u").unwrap(),
        PatchOp::add_instance(
            "C1",
            Master::Primitive(DeviceKind::Capacitor),
            nets(&["out", "0"]),
            Some("1p".to_string()),
            BTreeMap::new(),
        )
        .unwrap(),
        PatchOp::remove_parameter("w").unwrap(),
        PatchOp::remove_port("a").unwrap(),
    ]);
    let patched = patch.apply(&base).unwrap();

    // The input is untouched and the revision is not advanced.
    assert_eq!(base.ports(), ["a"]);
    assert_eq!(base.parameters().get("w").map(String::as_str), Some("1u"));
    assert_eq!(base.revision(), 0);
    assert_eq!(patched.revision(), 0);

    assert_eq!(patched.ports(), ["out"]);
    assert!(patched.parameters().is_empty());
    assert_eq!(
        patched.instances()["R1"]
            .parameters()
            .get("w")
            .map(String::as_str),
        Some("3u")
    );
    assert!(patched.instances().contains_key("C1"));

    // Committing through the store advances the durable revision.
    let root = unique_temp();
    let saved = SchematicStore::save(&root, 0, &patched).unwrap();
    assert_eq!(saved.revision(), 1);
    assert_eq!(SchematicStore::open(&root, "s").unwrap(), saved);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn patch_rejects_each_invalid_operation() {
    let base = Schematic::new("s")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_parameter("w", "1u")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap();

    let cases: Vec<(SchematicPatch, &str)> = vec![
        (
            SchematicPatch::new(vec![PatchOp::add_port("a").unwrap()]),
            "already exists",
        ),
        (
            SchematicPatch::new(vec![
                PatchOp::add_instance(
                    "R1",
                    Master::Primitive(DeviceKind::Resistor),
                    nets(&["x", "y"]),
                    Some("2k".to_string()),
                    BTreeMap::new(),
                )
                .unwrap(),
            ]),
            "already exists",
        ),
        (
            SchematicPatch::new(vec![PatchOp::remove_instance("nope").unwrap()]),
            "does not exist",
        ),
        (
            SchematicPatch::new(vec![PatchOp::remove_port("nope").unwrap()]),
            "does not exist",
        ),
        (
            SchematicPatch::new(vec![PatchOp::remove_parameter("nope").unwrap()]),
            "does not exist",
        ),
        (
            SchematicPatch::new(vec![
                PatchOp::set_instance_parameter("nope", "w", "2u").unwrap(),
            ]),
            "does not exist",
        ),
        (
            SchematicPatch::new(vec![PatchOp::remove_instance("R1").unwrap()]),
            "",
        ),
    ];
    for (index, (patch, expected)) in cases.iter().enumerate() {
        match patch.apply(&base) {
            Ok(result) => {
                assert_eq!(index, cases.len() - 1, "case {index} unexpectedly applied");
                assert!(!result.instances().contains_key("R1"));
            }
            Err(error) => assert!(
                error.0.contains(expected),
                "case {index}: '{}' does not contain '{expected}'",
                error.0
            ),
        }
    }

    // Invalid names and values fail while the operation is constructed.
    assert!(PatchOp::add_port("bad port").is_err());
    assert!(PatchOp::set_parameter("w", "bad value").is_err());
    assert!(PatchOp::set_instance_parameter("R1", "", "2u").is_err());
    assert!(
        PatchOp::add_instance(
            "M1",
            Master::Primitive(DeviceKind::Mosfet),
            nets(&["d", "g", "s"]),
            Some("nmos".to_string()),
            BTreeMap::new(),
        )
        .is_err()
    );
}

#[test]
fn patch_is_atomic_when_a_later_operation_fails() {
    let base = Schematic::new("s")
        .unwrap()
        .with_instance(resistor("R1", &["a", "b"], "1k"))
        .unwrap();
    let before = base.clone();
    let patch = SchematicPatch::new(vec![
        PatchOp::add_port("ok").unwrap(),
        PatchOp::remove_instance("missing").unwrap(),
    ]);
    assert!(patch.apply(&base).is_err());
    assert_eq!(base, before);
    // The first operation alone would have succeeded.
    assert!(
        SchematicPatch::new(vec![PatchOp::add_port("ok").unwrap()])
            .apply(&base)
            .is_ok()
    );
}

#[test]
fn describe_counts_operations_in_first_appearance_order() {
    let patch = SchematicPatch::new(vec![
        PatchOp::add_instance(
            "R1",
            Master::Primitive(DeviceKind::Resistor),
            nets(&["a", "b"]),
            Some("1k".to_string()),
            BTreeMap::new(),
        )
        .unwrap(),
        PatchOp::add_instance(
            "R2",
            Master::Primitive(DeviceKind::Resistor),
            nets(&["b", "0"]),
            Some("2k".to_string()),
            BTreeMap::new(),
        )
        .unwrap(),
        PatchOp::set_parameter("a", "1").unwrap(),
        PatchOp::set_parameter("b", "2").unwrap(),
        PatchOp::set_parameter("c", "3").unwrap(),
        PatchOp::set_parameter("d", "4").unwrap(),
        PatchOp::set_parameter("e", "5").unwrap(),
    ]);
    assert_eq!(
        patch.describe(),
        "7 operations: add_instance x2, set_parameter x5"
    );
    assert_eq!(SchematicPatch::new(Vec::new()).describe(), "0 operations");
}
