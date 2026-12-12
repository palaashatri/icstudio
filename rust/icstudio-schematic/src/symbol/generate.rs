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

use super::ir::{PinDirection, PinShape, SYMBOL_GRID, Symbol, SymbolError, SymbolPin, SymbolShape};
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
