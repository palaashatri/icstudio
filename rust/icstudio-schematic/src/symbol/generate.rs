//! Pure generation of a symbol from an ordered pin list.
//!
//! The geometry is deliberately plain and deterministic: `Output` pins sit
//! on the right column at `x = `[`GENERATED_BODY_WIDTH`], every other
//! direction (`Input`, `Bidirectional`, `Passive`, `Power`) on the left
//! column at `x = 0`. Within each side the k-th pin sits at
//! `y = -100 * k`, so every anchor is a multiple of
//! [`SYMBOL_GRID`](super::SYMBOL_GRID) on the 50-unit grid. One unfilled
//! body rectangle contains every anchor with a
//! [`GENERATED_BODY_MARGIN`] margin on all sides. Every generated pin has
//! length [`GENERATED_PIN_LENGTH`] and shape [`PinShape::Line`].

use std::collections::BTreeSet;
use std::path::Path;

use icstudio_pdk::PrimitiveDevice;

use super::codec::SymbolCodec;
use super::ir::{PinDirection, PinShape, SYMBOL_GRID, Symbol, SymbolError, SymbolPin, SymbolShape};
use super::store::SymbolStore;
use crate::ir::Schematic;

/// Anchor x of the right (`Output`) column, in database units.
pub const GENERATED_BODY_WIDTH: i64 = 400;

/// Length of every generated pin, in database units.
pub const GENERATED_PIN_LENGTH: i64 = 100;

/// Margin between a pin anchor and the body rectangle edge, in database units.
pub const GENERATED_BODY_MARGIN: i64 = 100;

/// Vertical step between successive pins on one side: two grid cells.
const PIN_ROW_STEP: i64 = 2 * SYMBOL_GRID;

/// Builds a symbol named `name` from ordered `(pin_name, direction)` pairs.
///
/// Pins keep their input order. `Output` pins anchor on the right column
/// (`x = `[`GENERATED_BODY_WIDTH`]); all other directions anchor on the left
/// column (`x = 0`). Within a side the k-th pin is at `y = -100 * k`. The
/// single body rectangle contains every anchor with a
/// [`GENERATED_BODY_MARGIN`] margin, every pin has length
/// [`GENERATED_PIN_LENGTH`] and shape [`PinShape::Line`], and the symbol
/// revision is zero.
///
/// An empty pin list is refused with
/// `symbol '<name>' has no pins`; more than [`MAX_PINS`](super::MAX_PINS)
/// pins fail through the usual `with_pin` limit and nothing partial is
/// returned.
pub fn symbol_from_pins(name: &str, pins: &[(&str, PinDirection)]) -> Result<Symbol, SymbolError> {
    if pins.is_empty() {
        return Err(SymbolError(format!("symbol '{name}' has no pins")));
    }
    let mut symbol = Symbol::new(name)?;
    let mut left_index: i64 = 0;
    let mut right_index: i64 = 0;
    let mut min_anchor: Option<(i64, i64)> = None;
    let mut max_anchor: Option<(i64, i64)> = None;
    for (pin_name, direction) in pins {
        let (x, side_index) = if matches!(direction, PinDirection::Output) {
            let index = right_index;
            right_index += 1;
            (GENERATED_BODY_WIDTH, index)
        } else {
            let index = left_index;
            left_index += 1;
            (0, index)
        };
        let position = (x, -PIN_ROW_STEP * side_index);
        match &mut min_anchor {
            Some(current) => {
                current.0 = current.0.min(position.0);
                current.1 = current.1.min(position.1);
            }
            None => min_anchor = Some(position),
        }
        match &mut max_anchor {
            Some(current) => {
                current.0 = current.0.max(position.0);
                current.1 = current.1.max(position.1);
            }
            None => max_anchor = Some(position),
        }
        let pin = SymbolPin::new(
            *pin_name,
            *direction,
            position,
            GENERATED_PIN_LENGTH,
            PinShape::Line,
        )?;
        symbol = symbol.with_pin(pin)?;
    }
    let (min, max) = (
        min_anchor.expect("non-empty pin list sets the minimum anchor"),
        max_anchor.expect("non-empty pin list sets the maximum anchor"),
    );
    let body = SymbolShape::Rect {
        a: (min.0 - GENERATED_BODY_MARGIN, min.1 - GENERATED_BODY_MARGIN),
        b: (max.0 + GENERATED_BODY_MARGIN, max.1 + GENERATED_BODY_MARGIN),
        filled: false,
    };
    symbol = symbol.with_shape(body)?;
    symbol.validate()?;
    Ok(symbol)
}

/// Generates the symbol for `schematic` from its ports.
///
/// The schematic is validated first and its validation errors surface
/// verbatim (as [`SymbolError`]). The symbol is named
/// `schematic.name()` verbatim and holds one pin per port string, in
/// `schematic.ports()` declaration order: a bus port such as `data[3:0]` is
/// a single pin with that exact name, so the pin count matches the
/// netlister's port-string count. Each pin's direction is the effective
/// [`Schematic::port_direction`] (an absent record copies as
/// [`PinDirection::Bidirectional`]). Geometry follows [`symbol_from_pins`].
///
/// A schematic with no ports is refused with
/// `schematic '<name>' has no ports`.
pub fn generate_symbol(schematic: &Schematic) -> Result<Symbol, SymbolError> {
    schematic.validate().map_err(|error| SymbolError(error.0))?;
    if schematic.ports().is_empty() {
        return Err(SymbolError(format!(
            "schematic '{}' has no ports",
            schematic.name()
        )));
    }
    let pins: Vec<(&str, PinDirection)> = schematic
        .ports()
        .iter()
        .map(|port| (port.as_str(), schematic.port_direction(port)))
        .collect();
    symbol_from_pins(schematic.name(), &pins)
}

/// Generates the symbol for a primitive `device` from its terminals.
///
/// The symbol is named `device.name` verbatim and holds one pin per
/// terminal, in `device.terminals` order, with each terminal direction
/// converted through `From<TerminalDirection> for PinDirection`. Device
/// metadata other than the name and terminals (kind, model, parameters,
/// parameter definitions) does not appear in the symbol. Geometry follows
/// [`symbol_from_pins`]: `Output` terminals anchor on the right column and
/// every other direction on the left. The revision is zero.
///
/// Generation failures surface verbatim from [`symbol_from_pins`]: an
/// invalid device or pin name, a duplicate terminal, or more than
/// [`MAX_PINS`](super::MAX_PINS) terminals; a device with no terminals is
/// refused with `symbol '<name>' has no pins`.
pub fn generate_device_symbol(device: &PrimitiveDevice) -> Result<Symbol, SymbolError> {
    let pins: Vec<(&str, PinDirection)> = device
        .terminals
        .iter()
        .map(|terminal| {
            (
                terminal.name.as_str(),
                PinDirection::from(terminal.direction),
            )
        })
        .collect();
    symbol_from_pins(&device.name, &pins)
}

/// Imports generated symbols for `devices` into the store at `root`.
///
/// All devices are pre-checked before anything is written:
///
/// 1. An empty `devices` slice is `Ok(vec![])` and touches nothing.
/// 2. Duplicate device names are refused with
///    `duplicate device name '<name>' in import` (the first duplicate in
///    input order).
/// 3. Every symbol is generated with [`generate_device_symbol`]; a
///    generation failure aborts the import with that error verbatim. A
///    device name that is not a safe symbol file name (the store's rule:
///    a path separator, `.`, or `..`) is likewise refused before writes.
/// 4. For each generated symbol whose name is already in
///    [`SymbolStore::list`], the stored symbol is opened and compared
///    against the generated one at the stored revision: the canonical
///    [`SymbolCodec::serialize`] bytes of the opened symbol must equal
///    those of `generated.with_revision(opened.revision())`. The codec is
///    deterministic, so this byte equality is the semantic equality
///    `generated.with_revision(opened.revision()) == opened`. Identical
///    symbols are skipped. Differing symbols are collected (in input
///    order) and refused together with
///    `device symbols conflict with existing symbols in store: <names>`,
///    listing every conflicting device name.
///
/// Only after the whole pre-check passes are new symbols saved, each as
/// [`SymbolStore::save`] with expected revision 0 so the store assigns
/// revision 1. Within this single call the pre-check makes validation and
/// conflict failures write nothing; a failure of the store itself while
/// writing later devices can still leave earlier ones saved, because the
/// store has no multi-symbol transaction. Store failures from
/// [`SymbolStore::list`], [`SymbolStore::open`], and
/// [`SymbolStore::save`] surface verbatim as [`SymbolError`], which is
/// why this function returns that type rather than a separate error type.
///
/// Returns the names of the newly imported devices in `devices` input
/// order (not sorted), excluding identical existing symbols that were
/// skipped.
pub fn import_device_symbols(
    devices: &[PrimitiveDevice],
    root: &Path,
) -> Result<Vec<String>, SymbolError> {
    if devices.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen = BTreeSet::new();
    for device in devices {
        if !seen.insert(device.name.as_str()) {
            return Err(SymbolError(format!(
                "duplicate device name '{}' in import",
                device.name
            )));
        }
    }
    // Generate (and file-name-check) everything before reading or writing
    // the store, so a bad device aborts with nothing written.
    let mut generated: Vec<Symbol> = Vec::with_capacity(devices.len());
    for device in devices {
        if device.name.contains('/')
            || device.name.contains('\\')
            || device.name == "."
            || device.name == ".."
        {
            return Err(SymbolError(format!(
                "symbol name '{}' is not a safe file name",
                device.name
            )));
        }
        generated.push(generate_device_symbol(device)?);
    }
    let existing_names: BTreeSet<String> = SymbolStore::list(root)?.into_iter().collect();
    let mut conflicts: Vec<String> = Vec::new();
    let mut to_import: Vec<usize> = Vec::new();
    for (index, (device, symbol)) in devices.iter().zip(&generated).enumerate() {
        if existing_names.contains(&device.name) {
            let opened = SymbolStore::open(root, &device.name)?;
            let at_current_revision = symbol.clone().with_revision(opened.revision());
            if SymbolCodec::serialize(&opened)? != SymbolCodec::serialize(&at_current_revision)? {
                conflicts.push(device.name.clone());
            }
        } else {
            to_import.push(index);
        }
    }
    if !conflicts.is_empty() {
        return Err(SymbolError(format!(
            "device symbols conflict with existing symbols in store: {}",
            conflicts.join(", ")
        )));
    }
    let mut imported = Vec::with_capacity(to_import.len());
    for index in to_import {
        let symbol = &generated[index];
        SymbolStore::save(root, 0, symbol)?;
        imported.push(symbol.name().to_string());
    }
    Ok(imported)
}
