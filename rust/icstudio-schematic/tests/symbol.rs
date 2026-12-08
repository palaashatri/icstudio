//! Symbol IR, codec, store, patch, binding, and geometry tests.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_schematic::{
    Instance, PinDirection, PinShape, Schematic, Symbol, SymbolCodec, SymbolPatch, SymbolPatchOp,
    SymbolPin, SymbolSaveError, SymbolShape, SymbolStore,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-symbol-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

fn pin(name: &str, x: i64, y: i64) -> SymbolPin {
    SymbolPin::new(name, PinDirection::Input, (x, y), 100, PinShape::Line).unwrap()
}

fn sample() -> Symbol {
    Symbol::new("inv")
        .unwrap()
        .with_pin(SymbolPin::new("A", PinDirection::Input, (0, 0), 100, PinShape::Line).unwrap())
        .unwrap()
        .with_pin(
            SymbolPin::new("Y", PinDirection::Output, (200, 0), 100, PinShape::Inverted).unwrap(),
        )
        .unwrap()
        .with_pin(
            SymbolPin::new(
                "VDD",
                PinDirection::Power,
                (100, 200),
                50,
                PinShape::NonLogic,
            )
            .unwrap(),
        )
        .unwrap()
        .with_pin(
            SymbolPin::new("VSS", PinDirection::Power, (100, -200), 50, PinShape::Line).unwrap(),
        )
        .unwrap()
        .with_shape(SymbolShape::Rect {
            a: (-50, -50),
            b: (250, 250),
            filled: false,
        })
        .unwrap()
        .with_shape(SymbolShape::Circle {
            center: (300, 0),
            radius: 25,
        })
        .unwrap()
        .with_revision(3)
}

#[test]
fn codec_round_trips_every_field_and_escape() {
    let original = sample()
        .with_pin(
            SymbolPin::new(
                "A\\backslash",
                PinDirection::Bidirectional,
                (-100, 50),
                75,
                PinShape::Clock,
            )
            .unwrap(),
        )
        .unwrap()
        .with_shape(SymbolShape::Text {
            position: (10, -20),
            text: "a\tb\\c\nd\re".to_string(),
        })
        .unwrap();
    let text = SymbolCodec::serialize(&original).unwrap();
    assert!(text.starts_with("ICSTUDIO_SYMBOL\t1\n"));
    assert!(text.ends_with('\n'));
    // Backslashes, tabs, and newlines are escaped, not dropped.
    assert!(text.contains("pin\tA\\\\backslash\tbidirectional\t-100\t50\t75\tclock\n"));
    assert!(text.contains("shape\ttext\t10\t-20\ta\\tb\\\\c\\nd\\re\n"));
    assert!(text.contains("shape\trect\t-50\t-50\t250\t250\tfalse\n"));
    assert!(text.contains("shape\tcircle\t300\t0\t25\n"));

    let decoded = SymbolCodec::deserialize(&text).unwrap();
    assert_eq!(decoded, original);
    assert_eq!(decoded.revision(), 3);
}

#[test]
fn codec_preserves_pin_and_shape_order() {
    let symbol = Symbol::new("ordered")
        .unwrap()
        .with_pin(pin("Z", 0, 0))
        .unwrap()
        .with_pin(pin("A", 0, 100))
        .unwrap()
        .with_shape(SymbolShape::Line {
            a: (0, 0),
            b: (10, 10),
        })
        .unwrap()
        .with_shape(SymbolShape::Line {
            a: (20, 20),
            b: (30, 30),
        })
        .unwrap();
    let text = SymbolCodec::serialize(&symbol).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "ICSTUDIO_SYMBOL\t1");
    assert_eq!(lines[1], "symbol\tordered\t0");
    assert!(lines[2].starts_with("pin\tZ\t"));
    assert!(lines[3].starts_with("pin\tA\t"));
    assert_eq!(lines[4], "shape\tline\t0\t0\t10\t10");
    assert_eq!(lines[5], "shape\tline\t20\t20\t30\t30");
    // Deterministic: serializing the decoded value yields the same bytes.
    assert_eq!(
        SymbolCodec::serialize(&SymbolCodec::deserialize(&text).unwrap()).unwrap(),
        text
    );
}

#[test]
fn codec_rejects_malformed_text() {
    let cases = [
        "",
        "ICSTUDIO_SYMBOL\t2\n",
        "ICSTUDIO_SYMBOL\t1\npin\tA\tinput\t0\t0\t100\tline\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\nnope\ta\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\nsymbol\tt\t0\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\tx\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\npin\tA\tinput\tx\t0\t100\tline\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\npin\tA\tnope\t0\t0\t100\tline\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\npin\tA\tinput\t0\t0\t100\tnope\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\nshape\tnope\t0\t0\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\nshape\trect\t0\t0\t10\t10\tmaybe\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\nshape\tline\t0\t0\t10\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\npin\tA\tinput\t0\t0\t100\tline\npin\tA\tinput\t0\t100\t100\tline\n",
        "ICSTUDIO_SYMBOL\t1\nsymbol\ts\t0\nshape\ttext\t0\t0\ta\\qb\n",
        "ICSTUDIO_SYMBOL\t1\r\nsymbol\ts\t0\r\n",
        "ICSTUDIO_SYMBOL\t1\n\nsymbol\ts\t0\n",
    ];
    for (index, text) in cases.iter().enumerate() {
        assert!(
            SymbolCodec::deserialize(text).is_err(),
            "case {index} unexpectedly parsed: {text:?}"
        );
    }
}

#[test]
fn validation_rejects_invalid_symbols_and_pins() {
    // Symbol names follow the schematic name contract.
    assert!(Symbol::new("").is_err());
    assert!(Symbol::new("bad name").is_err());
    assert!(Symbol::new("bad\tname").is_err());

    // Pin names are 1..=128 printable characters and unique.
    assert!(
        SymbolPin::new("", PinDirection::Input, (0, 0), 100, PinShape::Line).is_err(),
        "empty pin name"
    );
    assert!(
        SymbolPin::new(
            "x".repeat(129),
            PinDirection::Input,
            (0, 0),
            100,
            PinShape::Line
        )
        .is_err(),
        "129-character pin name"
    );
    assert!(
        SymbolPin::new("A\tB", PinDirection::Input, (0, 0), 100, PinShape::Line).is_err(),
        "control character in pin name"
    );
    assert!(
        SymbolPin::new(
            "x".repeat(128),
            PinDirection::Input,
            (0, 0),
            100,
            PinShape::Line
        )
        .is_ok(),
        "128-character pin name"
    );
    let duplicate = Symbol::new("s")
        .unwrap()
        .with_pin(pin("A", 0, 0))
        .unwrap()
        .with_pin(pin("A", 0, 100));
    let error = duplicate.unwrap_err();
    assert!(error.0.contains("pin 'A' already exists"), "{}", error.0);

    // Pin positions must be on the grid and lengths positive.
    for (position, length, expected) in [
        ((1, 0), 100, "off the 50-unit grid"),
        ((0, -25), 100, "off the 50-unit grid"),
        ((0, 0), 0, "length 0 is not in 1..="),
        ((0, 0), -100, "length -100 is not in 1..="),
    ] {
        let error =
            SymbolPin::new("P", PinDirection::Input, position, length, PinShape::Line).unwrap_err();
        assert!(
            error.0.contains(expected),
            "position {position:?} length {length}: {}",
            error.0
        );
        assert!(error.0.contains("'P'"), "error names the pin: {}", error.0);
    }

    // Shape invariants.
    let symbol = Symbol::new("s").unwrap();
    assert!(
        symbol
            .clone()
            .with_shape(SymbolShape::Line {
                a: (0, 0),
                b: (0, 0)
            })
            .is_err()
    );
    assert!(
        symbol
            .clone()
            .with_shape(SymbolShape::Circle {
                center: (0, 0),
                radius: 0
            })
            .is_err()
    );
    assert!(
        symbol
            .clone()
            .with_shape(SymbolShape::Text {
                position: (0, 0),
                text: String::new()
            })
            .is_err()
    );
    assert!(
        symbol
            .with_shape(SymbolShape::Rect {
                a: (0, 0),
                b: (10, 10),
                filled: true
            })
            .is_ok()
    );
}

#[test]
fn store_round_trips_and_rejects_stale_revisions() {
    let root = unique_temp();
    let symbol = sample();

    let saved = SymbolStore::save(&root, 0, &symbol).unwrap();
    assert_eq!(saved.revision(), 1);

    let error = SymbolStore::save(&root, 0, &symbol).unwrap_err();
    assert!(
        error.0.contains("revision conflict: expected 0, current 1"),
        "{}",
        error.0
    );

    match SymbolStore::save_with_report(&root, 0, &symbol) {
        Err(SymbolSaveError::Conflict(conflict)) => {
            assert_eq!(conflict.expected(), 0);
            assert_eq!(conflict.current(), 1);
            assert_eq!(
                conflict.message(),
                "revision conflict: expected 0, current 1"
            );
        }
        other => panic!("expected a conflict, got {other:?}"),
    }

    let saved = SymbolStore::save(&root, 1, &symbol).unwrap();
    assert_eq!(saved.revision(), 2);
    assert_eq!(SymbolStore::open(&root, "inv").unwrap(), saved);

    SymbolStore::save(&root, 0, &Symbol::new("alpha").unwrap()).unwrap();
    assert_eq!(
        SymbolStore::list(&root).unwrap(),
        vec!["alpha".to_string(), "inv".to_string()]
    );

    assert!(SymbolStore::open(&root, "missing").is_err());
    assert!(SymbolStore::open(&root, "../escape").is_err());
    assert!(
        SymbolStore::save(&root, 0, &Symbol::new("bad/name").unwrap()).is_err(),
        "path separators are rejected"
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn patch_applies_in_order_without_advancing_the_revision() {
    let base = sample();
    let line = SymbolShape::Line {
        a: (0, 0),
        b: (10, 10),
    };
    let base = base.with_shape(line.clone()).unwrap();
    let patch = SymbolPatch::new(vec![
        SymbolPatchOp::add_pin(pin("B", 0, -100)),
        SymbolPatchOp::move_pin("A", (50, 50)).unwrap(),
        SymbolPatchOp::add_shape(SymbolShape::Text {
            position: (0, 0),
            text: "hello".to_string(),
        }),
        SymbolPatchOp::remove_shape(2),
        SymbolPatchOp::rename_symbol("amp").unwrap(),
    ]);
    let patched = patch.apply(&base).unwrap();

    // The input is untouched and the revision is not advanced.
    assert_eq!(base.name(), "inv");
    assert_eq!(base.revision(), 3);
    assert_eq!(base.pin("A").unwrap().position(), (0, 0));
    assert_eq!(patched.revision(), 3);

    assert_eq!(patched.name(), "amp");
    assert_eq!(patched.pin("A").unwrap().position(), (50, 50));
    assert!(patched.pin("B").is_some());
    assert!(!patched.graphics().contains(&line));
    assert_eq!(
        patched.graphics().last(),
        Some(&SymbolShape::Text {
            position: (0, 0),
            text: "hello".to_string()
        })
    );
    assert_eq!(
        patch.describe(),
        "5 operations: add_pin x1, move_pin x1, add_shape x1, remove_shape x1, rename_symbol x1"
    );

    // Committing through the store advances the durable revision.
    let root = unique_temp();
    let saved = SymbolStore::save(&root, 0, &patched).unwrap();
    assert_eq!(saved.revision(), 1);
    assert_eq!(SymbolStore::open(&root, "amp").unwrap(), saved);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn patch_rejects_each_invalid_operation() {
    let base = sample();
    let cases: Vec<(SymbolPatch, &str)> = vec![
        (
            SymbolPatch::new(vec![SymbolPatchOp::add_pin(pin("A", 0, 100))]),
            "pin 'A' already exists",
        ),
        (
            SymbolPatch::new(vec![SymbolPatchOp::remove_pin("nope").unwrap()]),
            "pin 'nope' does not exist",
        ),
        (
            SymbolPatch::new(vec![SymbolPatchOp::move_pin("nope", (0, 0)).unwrap()]),
            "pin 'nope' does not exist",
        ),
        (
            SymbolPatch::new(vec![SymbolPatchOp::remove_shape(99)]),
            "shape index 99 is out of range",
        ),
    ];
    for (index, (patch, expected)) in cases.iter().enumerate() {
        let error = patch.apply(&base).unwrap_err();
        assert!(
            error.0.contains(expected),
            "case {index}: '{}' does not contain '{expected}'",
            error.0
        );
    }

    // Invalid names and positions fail while the operation is constructed.
    assert!(SymbolPatchOp::remove_pin("").is_err());
    assert!(SymbolPatchOp::move_pin("A", (1, 0)).is_err());
    assert!(SymbolPatchOp::rename_symbol("bad name").is_err());
}

#[test]
fn patch_is_atomic_when_a_later_operation_fails() {
    let base = sample();
    let before = base.clone();
    let patch = SymbolPatch::new(vec![
        SymbolPatchOp::add_pin(pin("OK", 0, 300)),
        SymbolPatchOp::remove_pin("missing").unwrap(),
    ]);
    assert!(patch.apply(&base).is_err());
    assert_eq!(base, before);
    // The first operation alone would have succeeded.
    assert!(
        SymbolPatch::new(vec![SymbolPatchOp::add_pin(pin("OK", 0, 300))])
            .apply(&base)
            .is_ok()
    );
}

#[test]
fn binding_maps_pin_order_to_terminals() {
    let symbol = sample();
    let instance = Instance::subcircuit("X1", "inv", nets(&["in", "out", "vdd", "vss"])).unwrap();

    let binding = symbol.bind_instance(&instance).unwrap();
    assert_eq!(binding.len(), 4);
    let pairs: Vec<(&str, &str)> = binding
        .assignments()
        .iter()
        .map(|assignment| (assignment.pin(), assignment.terminal()))
        .collect();
    assert_eq!(
        pairs,
        [("A", "in"), ("Y", "out"), ("VDD", "vdd"), ("VSS", "vss")]
    );
    assert_eq!(binding.terminal_for_pin("Y"), Some("out"));
    assert_eq!(binding.pin_for_terminal("vdd"), Some("VDD"));
    assert_eq!(binding.terminal_for_pin("nope"), None);

    // The schematic helper resolves the instance by name.
    let schematic = Schematic::new("top")
        .unwrap()
        .with_instance(instance)
        .unwrap();
    assert_eq!(schematic.bind_symbol(&symbol, "X1").unwrap(), binding);
}

#[test]
fn binding_reports_count_and_master_mismatches() {
    let symbol = sample();

    let short = Instance::subcircuit("X1", "inv", nets(&["in", "out", "vdd"])).unwrap();
    let error = symbol.bind_instance(&short).unwrap_err();
    assert!(
        error
            .0
            .contains("instance 'X1' has 3 terminals but symbol 'inv' has 4 pins"),
        "{}",
        error.0
    );

    let other_master =
        Instance::subcircuit("X2", "other", nets(&["in", "out", "vdd", "vss"])).unwrap();
    let error = symbol.bind_instance(&other_master).unwrap_err();
    assert!(
        error
            .0
            .contains("instance 'X2' master 'other' does not match symbol 'inv'"),
        "{}",
        error.0
    );

    let schematic = Schematic::new("top").unwrap();
    let error = schematic.bind_symbol(&symbol, "missing").unwrap_err();
    assert!(
        error
            .0
            .contains("instance 'missing' does not exist in schematic 'top'"),
        "{}",
        error.0
    );
}

#[test]
fn pin_endpoints_and_symbol_bounds_are_exact_integers() {
    let pin = SymbolPin::new("P", PinDirection::Input, (100, -200), 150, PinShape::Line).unwrap();
    assert_eq!(pin.anchor(), (100, -200));
    assert_eq!(pin.endpoint(), (250, -200));

    // Negative grid positions are valid.
    assert!(SymbolPin::new("N", PinDirection::Input, (-100, -50), 50, PinShape::Line).is_ok());

    let symbol = Symbol::new("box")
        .unwrap()
        .with_pin(SymbolPin::new("P", PinDirection::Input, (0, 0), 100, PinShape::Line).unwrap())
        .unwrap()
        .with_shape(SymbolShape::Rect {
            a: (-50, -50),
            b: (50, 50),
            filled: false,
        })
        .unwrap();
    let bounds = symbol.bounds().unwrap();
    assert_eq!(bounds.min(), (-50, -50));
    assert_eq!(bounds.max(), (100, 50));
    assert_eq!(bounds.width(), 150);
    assert_eq!(bounds.height(), 100);
    assert!(Symbol::new("empty").unwrap().bounds().is_none());
}
