//! Schematic IR, connectivity, and hierarchical netlisting (M2).
//!
//! [`Schematic`] is an ordered-port cell with parameters and named
//! [`Instance`]s. An instance's [`Master`] is either a primitive structural
//! device ([`DeviceKind`]) or another schematic (a subcircuit). Ports and
//! terminals may be scalar nets, bit-selects (`data[2]`), or bus ranges
//! (`data[3:0]`); see [`NetRef`] for the parsed view and bit order.
//!
//! * [`netlist`] recursively flattens a hierarchy into a validated
//!   [`icstudio_netlist::Netlist`] by emitting structural SPICE text and
//!   parsing it with [`icstudio_netlist::SpiceParser`].
//! * [`Schematic::connectivity`] groups terminals into
//!   [`icstudio_connectivity::Net`]s after explicit [`NetMerge`] records, and
//!   [`Schematic::are_connected`] proves two terminals are on one net.
//! * [`Symbol`] is the editor foundation for cell symbols: ordered pins and
//!   graphics on an integer grid, with a deterministic codec, a
//!   revision-checked store, all-or-nothing patches, and instance binding.
//!
//! Every collection is ordered (`Vec`/`BTreeMap`), so all operations are
//! deterministic. No `unsafe`.

mod codec;
mod connectivity;
mod diff;
pub mod erc;
mod file_lock;
mod ir;
mod netlister;
mod patch;
mod store;
mod symbol;

pub use codec::SchematicCodec;
pub use connectivity::NetMerge;
pub use diff::{ParameterChange, SchematicDiff};
pub use icstudio_netlist::DeviceKind;
pub use icstudio_pdk::{
    DevicePackage, ParameterDef, ParameterType, PrimitiveDevice, PrimitiveDeviceKind,
    PrimitiveTerminal,
};
pub use ir::{
    Instance, MAX_BUS_INDEX, MAX_GRAPHICAL_COORDINATE, MAX_NAME_BYTES, MAX_WIRE_VIA_POINTS, Master,
    NetLabel, NetRef, Orientation, PinRef, SCHEMATIC_GRID, Schematic, Wire,
    schematic_kind_for_primitive_device, validate_instance_against_device,
    validate_instance_parameters,
};
pub use netlister::{netlist, netlist_with_package};
pub use patch::{PatchOp, SchematicPatch};
pub use store::{SchematicConflict, SchematicSaveError, SchematicStore};
pub use symbol::{
    Bounds, GENERATED_BODY_MARGIN, GENERATED_BODY_WIDTH, GENERATED_PIN_LENGTH, MAX_PIN_LENGTH,
    MAX_PIN_NAME_CHARS, MAX_PINS, MAX_SHAPES, MAX_TEXT_CHARS, PinAssignment, PinBinding,
    PinDirection, PinShape, SYMBOL_GRID, Symbol, SymbolCodec, SymbolConflict, SymbolError,
    SymbolPatch, SymbolPatchOp, SymbolPin, SymbolSaveError, SymbolShape, SymbolStore,
    generate_device_symbol, generate_symbol, import_device_symbols, symbol_from_pins,
};

/// Schematic, connectivity, or netlisting error with a human-readable message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchematicError(pub String);

impl std::fmt::Display for SchematicError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SchematicError {}

impl From<icstudio_netlist::NetlistError> for SchematicError {
    fn from(error: icstudio_netlist::NetlistError) -> Self {
        SchematicError(error.0)
    }
}
