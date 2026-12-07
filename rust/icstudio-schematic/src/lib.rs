//! Schematic IR, connectivity, and hierarchical netlisting (M2).
//!
//! [`Schematic`] is an ordered-port cell with parameters and named
//! [`Instance`]s. An instance's [`Master`] is either a primitive structural
//! device ([`DeviceKind`]) or another schematic (a subcircuit).
//!
//! * [`netlist`] recursively flattens a hierarchy into a validated
//!   [`icstudio_netlist::Netlist`] by emitting structural SPICE text and
//!   parsing it with [`icstudio_netlist::SpiceParser`].
//! * [`Schematic::connectivity`] groups terminals into
//!   [`icstudio_connectivity::Net`]s after explicit [`NetMerge`] records, and
//!   [`Schematic::are_connected`] proves two terminals are on one net.
//!
//! Every collection is ordered (`Vec`/`BTreeMap`), so all operations are
//! deterministic. No `unsafe`.

mod codec;
mod connectivity;
mod diff;
mod ir;
mod netlister;
mod patch;
mod store;

pub use codec::SchematicCodec;
pub use connectivity::NetMerge;
pub use diff::{ParameterChange, SchematicDiff};
pub use icstudio_netlist::DeviceKind;
pub use ir::{Instance, MAX_NAME_BYTES, Master, Schematic};
pub use netlister::netlist;
pub use patch::{PatchOp, SchematicPatch};
pub use store::{SchematicConflict, SchematicSaveError, SchematicStore};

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
