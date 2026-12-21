//! Primitive-device symbol generation and store import (S8 Phase 5 core).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use icstudio_pdk::{
    DevicePackage, PrimitiveDevice, PrimitiveDeviceKind, PrimitiveTerminal, TerminalDirection,
};
use icstudio_schematic::{
    GENERATED_BODY_MARGIN, GENERATED_BODY_WIDTH, GENERATED_PIN_LENGTH, PinDirection, PinShape,
    Symbol, SymbolCodec, SymbolShape, SymbolStore, generate_device_symbol, import_device_symbols,
    symbol_from_pins,
};

static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn unique_temp() -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "icstudio-device-symbol-import-{}-{}",
        std::process::id(),
        TEMPORARY.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn scaffold(name: &str) -> PrimitiveDevice {
    DevicePackage::sky130_style()
        .device(name)
        .unwrap_or_else(|| panic!("scaffold device {name}"))
        .clone()
}

fn terminal(name: &str, direction: TerminalDirection) -> PrimitiveTerminal {
    PrimitiveTerminal {
        name: name.to_string(),
        direction,
    }
}

/// A MOSFET-kind fixture carrying `Output` terminals, which no scaffold
/// device has, to pin the right-column geometry.
fn custom_output_device() -> PrimitiveDevice {
    PrimitiveDevice::new(
        "custommos",
        PrimitiveDeviceKind::Nmos,
        vec![
            terminal("in", TerminalDirection::Input),
            terminal("out", TerminalDirection::Output),
            terminal("out2", TerminalDirection::Output),
            terminal("io", TerminalDirection::Bidirectional),
        ],
        "custommos",
        BTreeMap::new(),
        Vec::new(),
    )
    .unwrap()
}

fn symbol_file(root: &Path, name: &str) -> PathBuf {
    root.join(".icstudio")
        .join("symbols")
        .join(format!("{name}.icsym"))
}

#[test]
fn generate_device_symbol_from_scaffold_nmos_pins_names_order_and_directions() {
    let device = scaffold("nmos");
    let symbol = generate_device_symbol(&device).unwrap();

    assert_eq!(symbol.name(), "nmos");
    assert_eq!(symbol.revision(), 0);
    let pins: Vec<(&str, PinDirection)> = symbol
        .pins()
        .iter()
        .map(|pin| (pin.name(), pin.direction()))
        .collect();
    assert_eq!(
        pins,
        [
            ("d", PinDirection::Bidirectional),
            ("g", PinDirection::Input),
            ("s", PinDirection::Bidirectional),
            ("b", PinDirection::Passive),
        ]
    );
    // No scaffold terminal is an Output, so every pin anchors on the left.
    let positions: Vec<(i64, i64)> = symbol.pins().iter().map(|pin| pin.position()).collect();
    assert_eq!(positions, [(0, 0), (0, -100), (0, -200), (0, -300)]);
    for pin in symbol.pins() {
        assert_eq!(pin.length(), GENERATED_PIN_LENGTH);
        assert_eq!(pin.shape(), PinShape::Line);
    }
    assert_eq!(
        symbol.graphics(),
        [SymbolShape::Rect {
            a: (-GENERATED_BODY_MARGIN, -400),
            b: (GENERATED_BODY_MARGIN, GENERATED_BODY_MARGIN),
            filled: false,
        }]
    );
    // Generation is exactly symbol_from_pins over the terminals in order.
    let expected = symbol_from_pins(
        "nmos",
        &[
            ("d", PinDirection::Bidirectional),
            ("g", PinDirection::Input),
            ("s", PinDirection::Bidirectional),
            ("b", PinDirection::Passive),
        ],
    )
    .unwrap();
    assert_eq!(symbol, expected);
}

#[test]
fn generate_device_symbol_from_pmos_res_and_cap_scaffolds() {
    let pmos = generate_device_symbol(&scaffold("pmos")).unwrap();
    assert_eq!(pmos.name(), "pmos");
    let pins: Vec<(&str, PinDirection)> = pmos
        .pins()
        .iter()
        .map(|pin| (pin.name(), pin.direction()))
        .collect();
    assert_eq!(
        pins,
        [
            ("d", PinDirection::Bidirectional),
            ("g", PinDirection::Input),
            ("s", PinDirection::Bidirectional),
            ("b", PinDirection::Passive),
        ]
    );

    for name in ["res", "cap"] {
        let symbol = generate_device_symbol(&scaffold(name)).unwrap();
        assert_eq!(symbol.name(), name);
        assert_eq!(symbol.revision(), 0);
        let pins: Vec<(&str, PinDirection)> = symbol
            .pins()
            .iter()
            .map(|pin| (pin.name(), pin.direction()))
            .collect();
        assert_eq!(
            pins,
            [("p", PinDirection::Passive), ("n", PinDirection::Passive),],
            "{name}"
        );
        let positions: Vec<(i64, i64)> = symbol.pins().iter().map(|pin| pin.position()).collect();
        assert_eq!(positions, [(0, 0), (0, -100)], "{name}");
    }
}

#[test]
fn generate_device_symbol_places_output_terminals_on_the_right() {
    let symbol = generate_device_symbol(&custom_output_device()).unwrap();

    let expected: [(&str, PinDirection, (i64, i64)); 4] = [
        ("in", PinDirection::Input, (0, 0)),
        ("out", PinDirection::Output, (GENERATED_BODY_WIDTH, 0)),
        ("out2", PinDirection::Output, (GENERATED_BODY_WIDTH, -100)),
        ("io", PinDirection::Bidirectional, (0, -100)),
    ];
    assert_eq!(symbol.pins().len(), expected.len());
    for (pin, (name, direction, position)) in symbol.pins().iter().zip(expected) {
        assert_eq!(pin.name(), name);
        assert_eq!(pin.direction(), direction, "pin {name}");
        assert_eq!(pin.anchor(), position, "pin {name}");
        assert_eq!(pin.length(), GENERATED_PIN_LENGTH);
        assert_eq!(pin.shape(), PinShape::Line);
    }
    assert_eq!(
        symbol.graphics(),
        [SymbolShape::Rect {
            a: (-GENERATED_BODY_MARGIN, -200),
            b: (
                GENERATED_BODY_WIDTH + GENERATED_BODY_MARGIN,
                GENERATED_BODY_MARGIN
            ),
            filled: false,
        }]
    );
    let text = SymbolCodec::serialize(&symbol).unwrap();
    assert_eq!(SymbolCodec::deserialize(&text).unwrap(), symbol);
}

#[test]
fn generate_device_symbol_refuses_a_device_with_no_terminals_by_name() {
    // Built by struct literal to bypass the arity check in PrimitiveDevice::new.
    let device = PrimitiveDevice {
        name: "emptydev".to_string(),
        kind: PrimitiveDeviceKind::Resistor,
        terminals: Vec::new(),
        model: "emptydev".to_string(),
        parameters: BTreeMap::new(),
        parameter_defs: Vec::new(),
    };
    let error = generate_device_symbol(&device).unwrap_err();
    assert_eq!(error.0, "symbol 'emptydev' has no pins");
}

#[test]
fn import_into_empty_store_writes_rev1_and_returns_input_order() {
    let root = unique_temp();
    // Input order is deliberately not alphabetical: the result must follow
    // the devices, not the sorted store listing.
    let devices = vec![scaffold("res"), scaffold("nmos")];

    let imported = import_device_symbols(&devices, &root).unwrap();
    assert_eq!(imported, ["res", "nmos"]);

    for device in &devices {
        let path = symbol_file(&root, &device.name);
        assert!(path.is_file(), "{}", path.display());
        let opened = SymbolStore::open(&root, &device.name).unwrap();
        let expected = generate_device_symbol(device).unwrap().with_revision(1);
        assert_eq!(opened, expected, "{}", device.name);
        assert_eq!(opened.revision(), 1);
    }
    assert_eq!(
        SymbolStore::list(&root).unwrap(),
        vec!["nmos".to_string(), "res".to_string()]
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn reimport_of_identical_devices_is_empty_and_leaves_bytes_unchanged() {
    let root = unique_temp();
    let devices = vec![scaffold("nmos"), scaffold("cap")];
    assert_eq!(
        import_device_symbols(&devices, &root).unwrap(),
        ["nmos", "cap"]
    );
    let bytes_before: Vec<(String, Vec<u8>)> = devices
        .iter()
        .map(|device| {
            (
                device.name.clone(),
                std::fs::read(symbol_file(&root, &device.name)).unwrap(),
            )
        })
        .collect();

    let imported = import_device_symbols(&devices, &root).unwrap();
    assert_eq!(imported, Vec::<String>::new());

    for (name, bytes) in &bytes_before {
        assert_eq!(
            std::fs::read(symbol_file(&root, name)).unwrap(),
            *bytes,
            "{name} bytes unchanged"
        );
        assert_eq!(SymbolStore::open(&root, name).unwrap().revision(), 1);
    }
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn import_conflict_aborts_all_and_writes_nothing_new() {
    let root = unique_temp();
    let nmos = scaffold("nmos");
    assert_eq!(
        import_device_symbols(std::slice::from_ref(&nmos), &root).unwrap(),
        ["nmos"]
    );

    // Hand-modify the stored nmos symbol: same name, different drawing
    // (an extra text shape), saved at the current revision so the store
    // now holds rev2 content that generation does not reproduce.
    let opened = SymbolStore::open(&root, "nmos").unwrap();
    let modified: Symbol = opened
        .clone()
        .with_shape(SymbolShape::Text {
            position: (0, 0),
            text: "hand edited".to_string(),
        })
        .unwrap();
    let saved = SymbolStore::save(&root, opened.revision(), &modified).unwrap();
    assert_eq!(saved.revision(), 2);
    let modified_bytes = std::fs::read(symbol_file(&root, "nmos")).unwrap();

    // One brand-new device first, then the conflicting one: a sequential
    // import would write cap before discovering the conflict.
    let devices = vec![scaffold("cap"), nmos];
    let error = import_device_symbols(&devices, &root).unwrap_err();
    assert_eq!(
        error.0,
        "device symbols conflict with existing symbols in store: nmos"
    );

    assert!(
        !symbol_file(&root, "cap").exists(),
        "new device must not be written on conflict"
    );
    assert_eq!(SymbolStore::list(&root).unwrap(), ["nmos".to_string()]);
    assert_eq!(
        std::fs::read(symbol_file(&root, "nmos")).unwrap(),
        modified_bytes,
        "conflicting stored symbol untouched"
    );
    assert_eq!(SymbolStore::open(&root, "nmos").unwrap().revision(), 2);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn import_duplicate_device_names_is_a_named_error_and_writes_nothing() {
    let root = unique_temp();
    let devices = vec![scaffold("res"), scaffold("nmos"), scaffold("res")];
    let error = import_device_symbols(&devices, &root).unwrap_err();
    assert_eq!(error.0, "duplicate device name 'res' in import");

    assert_eq!(SymbolStore::list(&root).unwrap(), Vec::<String>::new());
    assert!(!symbol_file(&root, "res").exists());
    assert!(!symbol_file(&root, "nmos").exists());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn import_empty_input_is_ok_and_empty() {
    let root = unique_temp();
    let imported = import_device_symbols(&[], &root).unwrap();
    assert_eq!(imported, Vec::<String>::new());
    assert_eq!(SymbolStore::list(&root).unwrap(), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(root);
}
