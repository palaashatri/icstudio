//! Symbol IR and editor foundation.
//!
//! A [`Symbol`] is the editable drawing of one cell's schematic symbol: a
//! named, revisioned list of ordered [`SymbolPin`]s and [`SymbolShape`]
//! graphics on an integer grid. Pins are ordered because a schematic
//! [`Instance`](crate::Instance) binds its terminals positionally to them.
//!
//! * [`SymbolCodec`] is the deterministic, versioned text form.
//! * [`SymbolStore`] persists symbols under `<root>/.icstudio/symbols`.
//! * [`SymbolPatch`] applies all-or-nothing editor operations.
//! * [`Symbol::bind_instance`] and [`Schematic::bind_symbol`](crate::Schematic::bind_symbol)
//!   check that an instance's terminals line up with the symbol pins.

mod binding;
mod codec;
mod ir;
mod patch;
mod store;

pub use binding::{PinAssignment, PinBinding};
pub use codec::SymbolCodec;
pub use ir::{
    Bounds, MAX_PIN_LENGTH, MAX_PIN_NAME_CHARS, MAX_PINS, MAX_SHAPES, MAX_TEXT_CHARS, PinDirection,
    PinShape, SYMBOL_GRID, Symbol, SymbolError, SymbolPin, SymbolShape,
};
pub use patch::{SymbolPatch, SymbolPatchOp};
pub use store::{SymbolConflict, SymbolSaveError, SymbolStore};
