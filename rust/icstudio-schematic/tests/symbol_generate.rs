//! Pure symbol generation from schematics and pin lists.

use std::collections::BTreeMap;

use icstudio_netlist::{DeviceKind, SpiceWriter};
use icstudio_schematic::{
    GENERATED_BODY_MARGIN, GENERATED_BODY_WIDTH, GENERATED_PIN_LENGTH, Instance, PinDirection,
    PinShape, SYMBOL_GRID, Schematic, SymbolCodec, SymbolShape, generate_symbol, netlist,
    symbol_from_pins,
};

fn nets(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| name.to_string()).collect()
}

/// Mixed-direction fixture. `data[3:0]` deliberately carries no direction
/// record, so its effective direction is the absent = Bidirectional default.
fn fixture() -> Schematic {
    Schematic::new("amp")
        .unwrap()
        .with_port("a")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port("mode")
        .unwrap()
        .with_port("vdd")
        .unwrap()
        .with_port("out2")
        .unwrap()
        .with_port("en")
        .unwrap()
        .with_port_direction("a", PinDirection::Input)
        .unwrap()
        .with_port_direction("out", PinDirection::Output)
        .unwrap()
        .with_port_direction("mode", PinDirection::Passive)
        .unwrap()
        .with_port_direction("vdd", PinDirection::Power)
        .unwrap()
        .with_port_direction("out2", PinDirection::Output)
        .unwrap()
        .with_port_direction("en", PinDirection::Input)
        .unwrap()
}

#[test]
fn generation_copies_port_order_directions_and_bus_verbatim() {
    let schematic = fixture();
    let symbol = generate_symbol(&schematic).unwrap();

    assert_eq!(symbol.name(), "amp");
    assert_eq!(symbol.name(), schematic.name());
    assert_eq!(symbol.revision(), 0);

    // One pin per port string, in declaration order; the bus is one pin.
    let pin_names: Vec<&str> = symbol.pins().iter().map(|pin| pin.name()).collect();
    assert_eq!(pin_names, schematic.ports());
    assert_eq!(pin_names[1], "data[3:0]");
    assert_eq!(symbol.pins().len(), schematic.ports().len());

    // Directions are the effective port directions, absent -> Bidirectional.
    let directions: Vec<PinDirection> = symbol.pins().iter().map(|pin| pin.direction()).collect();
    assert_eq!(
        directions,
        [
            PinDirection::Input,
            PinDirection::Bidirectional,
            PinDirection::Output,
            PinDirection::Passive,
            PinDirection::Power,
            PinDirection::Output,
            PinDirection::Input,
        ]
    );
    for (pin, port) in symbol.pins().iter().zip(schematic.ports()) {
        assert_eq!(pin.direction(), schematic.port_direction(port));
        assert_eq!(pin.length(), GENERATED_PIN_LENGTH);
        assert_eq!(pin.shape(), PinShape::Line);
    }
}

#[test]
fn generation_places_pins_on_grid_by_side_with_body_margin() {
    let symbol = generate_symbol(&fixture()).unwrap();

    // Per-side counters: left pins (a, data, mode, vdd, en) step down the
    // x=0 column, right pins (out, out2) down the x=BODY_W column.
    let expected: [(&str, (i64, i64)); 7] = [
        ("a", (0, 0)),
        ("data[3:0]", (0, -100)),
        ("out", (GENERATED_BODY_WIDTH, 0)),
        ("mode", (0, -200)),
        ("vdd", (0, -300)),
        ("out2", (GENERATED_BODY_WIDTH, -100)),
        ("en", (0, -400)),
    ];
    assert_eq!(symbol.pins().len(), expected.len());
    for (pin, (name, position)) in symbol.pins().iter().zip(expected) {
        assert_eq!(pin.name(), name);
        assert_eq!(pin.position(), position, "pin {name}");
        assert_eq!(pin.anchor(), position);
        assert_eq!(pin.position().0 % SYMBOL_GRID, 0, "pin {name} x on grid");
        assert_eq!(pin.position().1 % SYMBOL_GRID, 0, "pin {name} y on grid");
        if pin.direction() == PinDirection::Output {
            assert_eq!(pin.position().0, GENERATED_BODY_WIDTH, "pin {name}");
        } else {
            assert_eq!(pin.position().0, 0, "pin {name}");
        }
    }

    // Exactly one body rectangle: anchors plus a 100-unit margin per side.
    let min_anchor = (
        expected.iter().map(|(_, p)| p.0).min().unwrap(),
        expected.iter().map(|(_, p)| p.1).min().unwrap(),
    );
    let max_anchor = (
        expected.iter().map(|(_, p)| p.0).max().unwrap(),
        expected.iter().map(|(_, p)| p.1).max().unwrap(),
    );
    assert_eq!(
        symbol.graphics(),
        [SymbolShape::Rect {
            a: (
                min_anchor.0 - GENERATED_BODY_MARGIN,
                min_anchor.1 - GENERATED_BODY_MARGIN
            ),
            b: (
                max_anchor.0 + GENERATED_BODY_MARGIN,
                max_anchor.1 + GENERATED_BODY_MARGIN
            ),
            filled: false,
        }]
    );
    // Anchors lie inside the rectangle with the margin on every side.
    let SymbolShape::Rect { a, b, filled } = symbol.graphics()[0] else {
        panic!("expected the body rectangle");
    };
    assert!(!filled);
    for pin in symbol.pins() {
        let (x, y) = pin.anchor();
        assert!(x - a.0 >= GENERATED_BODY_MARGIN && b.0 - x >= GENERATED_BODY_MARGIN);
        assert!(y - a.1 >= GENERATED_BODY_MARGIN && b.1 - y >= GENERATED_BODY_MARGIN);
    }

    // The generated symbol validates and round-trips through the codec.
    symbol.validate().unwrap();
    let text = SymbolCodec::serialize(&symbol).unwrap();
    assert_eq!(SymbolCodec::deserialize(&text).unwrap(), symbol);
}

#[test]
fn symbol_from_pins_generalizes_the_same_geometry() {
    // Right-side only: the rectangle hugs the x=BODY_W column.
    let right_only = symbol_from_pins(
        "righty",
        &[("y", PinDirection::Output), ("z", PinDirection::Output)],
    )
    .unwrap();
    let positions: Vec<(i64, i64)> = right_only.pins().iter().map(|pin| pin.position()).collect();
    assert_eq!(
        positions,
        [(GENERATED_BODY_WIDTH, 0), (GENERATED_BODY_WIDTH, -100)]
    );
    assert_eq!(
        right_only.graphics(),
        [SymbolShape::Rect {
            a: (GENERATED_BODY_WIDTH - GENERATED_BODY_MARGIN, -200),
            b: (GENERATED_BODY_WIDTH + GENERATED_BODY_MARGIN, 100),
            filled: false,
        }]
    );

    // Left-side only: the rectangle hugs the x=0 column.
    let left_only = symbol_from_pins(
        "lefty",
        &[
            ("a", PinDirection::Input),
            ("io", PinDirection::Bidirectional),
            ("vss", PinDirection::Power),
        ],
    )
    .unwrap();
    let positions: Vec<(i64, i64)> = left_only.pins().iter().map(|pin| pin.position()).collect();
    assert_eq!(positions, [(0, 0), (0, -100), (0, -200)]);
    assert_eq!(
        left_only.graphics(),
        [SymbolShape::Rect {
            a: (-GENERATED_BODY_MARGIN, -300),
            b: (GENERATED_BODY_MARGIN, GENERATED_BODY_MARGIN),
            filled: false,
        }]
    );
    let text = SymbolCodec::serialize(&left_only).unwrap();
    assert_eq!(SymbolCodec::deserialize(&text).unwrap(), left_only);
}

#[test]
fn generated_symbol_binds_parent_instance_positionally() {
    let symbol = generate_symbol(&fixture()).unwrap();

    let parent = Schematic::new("top")
        .unwrap()
        .with_instance(
            Instance::subcircuit(
                "X1",
                "amp",
                nets(&["na", "ndata", "nout", "nmode", "nvdd", "nout2", "nen"]),
            )
            .unwrap(),
        )
        .unwrap();

    // Pin i binds terminal i, in port declaration order.
    let binding = parent.bind_symbol(&symbol, "X1").unwrap();
    let pairs: Vec<(&str, &str)> = binding
        .assignments()
        .iter()
        .map(|assignment| (assignment.pin(), assignment.terminal()))
        .collect();
    assert_eq!(
        pairs,
        [
            ("a", "na"),
            ("data[3:0]", "ndata"),
            ("out", "nout"),
            ("mode", "nmode"),
            ("vdd", "nvdd"),
            ("out2", "nout2"),
            ("en", "nen"),
        ]
    );
    let direct = symbol.bind_instance(&parent.instances()["X1"]).unwrap();
    assert_eq!(direct, binding);
}

/// A small netlistable child: `in`, `data[3:0]`, `out` with two resistors.
fn cell() -> Schematic {
    Schematic::new("cell")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("out")
        .unwrap()
        .with_port_direction("in", PinDirection::Input)
        .unwrap()
        .with_port_direction("out", PinDirection::Output)
        .unwrap()
        .with_instance(
            Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "data[2]"]), "1k")
                .unwrap(),
        )
        .unwrap()
        .with_instance(
            Instance::primitive("R2", DeviceKind::Resistor, nets(&["data[3]", "out"]), "2k")
                .unwrap(),
        )
        .unwrap()
}

#[test]
fn netlist_bytes_are_unchanged_by_generation() {
    let child = cell();
    let mut library = BTreeMap::new();
    library.insert(child.name().to_string(), child.clone());
    let parent = Schematic::new("topgen")
        .unwrap()
        .with_port("in")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("outp")
        .unwrap()
        .with_instance(
            Instance::subcircuit("X1", "cell", nets(&["in", "data[3:0]", "outp"])).unwrap(),
        )
        .unwrap();

    let before = SpiceWriter::canonical_text(&netlist(&parent, &library).unwrap()).unwrap();

    // Generation is pure: it neither mutates the schematic nor feeds the
    // netlister, so the flattened SPICE bytes must not move.
    let symbol = generate_symbol(&child).unwrap();
    assert_eq!(symbol.pins().len(), 3);
    assert_eq!(child, cell());

    let after = SpiceWriter::canonical_text(&netlist(&parent, &library).unwrap()).unwrap();
    assert_eq!(before, after);
    assert!(after.contains("R_X1/R1"), "{after}");
    assert!(after.contains("R_X1/R2"), "{after}");
}

#[test]
fn zero_ports_and_empty_pin_list_are_refused_by_name() {
    let empty = Schematic::new("emptycell").unwrap();
    let error = generate_symbol(&empty).unwrap_err();
    assert_eq!(error.0, "schematic 'emptycell' has no ports");

    let error = symbol_from_pins("emptycell", &[]).unwrap_err();
    assert_eq!(error.0, "symbol 'emptycell' has no pins");
}

#[test]
fn more_than_max_pins_is_refused_by_name() {
    // 1025 uniquely named pins trip the with_pin limit, nothing partial.
    let names: Vec<String> = (0..=1024).map(|index| format!("p{index}")).collect();
    let pins: Vec<(&str, PinDirection)> = names
        .iter()
        .map(|name| (name.as_str(), PinDirection::Input))
        .collect();
    let error = symbol_from_pins("big", &pins).unwrap_err();
    assert_eq!(error.0, "symbol 'big' has more than 1024 pins");

    // The boundary itself is accepted.
    let names: Vec<String> = (0..1024).map(|index| format!("p{index}")).collect();
    let pins: Vec<(&str, PinDirection)> = names
        .iter()
        .map(|name| (name.as_str(), PinDirection::Input))
        .collect();
    let symbol = symbol_from_pins("big", &pins).unwrap();
    assert_eq!(symbol.pins().len(), 1024);

    // The same limit fires through generate_symbol for a 1025-port schematic.
    let mut wide = Schematic::new("widecell").unwrap();
    for index in 0..=1024 {
        wide = wide.with_port(format!("p{index}")).unwrap();
    }
    let error = generate_symbol(&wide).unwrap_err();
    assert_eq!(error.0, "symbol 'widecell' has more than 1024 pins");
}

#[test]
fn schematic_validation_failures_surface_verbatim() {
    // Two ports expand to the same scalar bit: the builder accepts both
    // spellings, validate() rejects the overlap, generation names it.
    let bad = Schematic::new("badcell")
        .unwrap()
        .with_port("data[3:0]")
        .unwrap()
        .with_port("data[2]")
        .unwrap();
    let expected = bad.validate().unwrap_err().0;
    assert_eq!(
        expected,
        "duplicate port 'data[2]' in schematic 'badcell': \
         ports expand to the same scalar net 'data[2]'"
    );
    let error = generate_symbol(&bad).unwrap_err();
    assert_eq!(error.0, expected);
}
