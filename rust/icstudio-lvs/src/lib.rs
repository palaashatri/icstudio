//! Native layout-versus-schematic over the hierarchical layout model and the
//! structural netlist.
//!
//! A deck is a tab-separated text file (`<TAB>` marks a tab):
//!
//! ```text
//! ICSTUDIO_LVS<TAB>1
//! conductor<TAB>M1<TAB>1<TAB>0
//! contact<TAB>VIA1<TAB>2<TAB>0
//! gate<TAB>POLY<TAB>3<TAB>0
//! diff<TAB>NDIFF<TAB>4<TAB>0
//! label<TAB>IN<TAB>5<TAB>0
//! ```
//!
//! # Extraction conventions
//!
//! The hierarchy is flattened from the top cell, applying every instance
//! transform. Paths and polygons are reduced to their bounding rectangles:
//! this is a bounded reference implementation over axis-aligned geometry.
//! Connectivity is a union-find: shapes on the same layer/datatype merge when
//! they touch or overlap, and a contact merges every shape it touches.
//! Diffusion is cut by every gate rectangle before the union, because the
//! channel under a gate is not a conductor, so the two sides of a MOSFET stay
//! separate nets.
//!
//! A MOSFET is one gate rectangle overlapping one diffusion rectangle. The
//! overlap is the channel: `L = min(extent_x, extent_y)` and
//! `W = max(extent_x, extent_y)` in database units. The diffusion is split
//! along the thin axis; the lower-coordinate side is reported as `drain` and
//! the higher as `source` (matching accepts the symmetric swap). The bounded
//! extractor recognises MOSFETs only: the deck has no two-terminal device
//! directive, so no resistors or capacitors are extracted. The `bulk`
//! terminal is not extracted (no body-contact geometry is modelled); the
//! netlist's bulk net is left unconstrained during matching.
//!
//! # Labels
//!
//! The layout model has no text geometry and GDSII text is not part of the
//! stored subset, so a label is not a string attached to a shape. Instead the
//! `label` directive declares a net name: every flattened shape on that
//! layer/datatype names the net it touches. A label that touches no shape, or
//! that spans several disconnected nets, is reported as a `label_conflict`
//! mismatch rather than silently merged.
//!
//! # Matching
//!
//! The netlist top circuit becomes a comparison graph (device kind, terminal
//! net names, model, W/L). Net correspondence starts from labels/ports,
//! refines by device signature, then backtracks over small graphs; W/L is
//! compared in meters with a 5% relative tolerance.
//!
//! No proprietary rule decks or foundry material are used; the deck and the
//! extraction are generic geometric operations over public GDSII concepts.

mod deck;
mod extract;
mod matcher;
mod netlist;
mod report;

pub use deck::{HEADER, LayerSpec, Role, RuleDeck, VERSION};
pub use extract::{ExtractedDevice, ExtractedNet, Extraction, TerminalRole, extract};
pub use matcher::PARAMETER_TOLERANCE;
pub use netlist::{ExpectedDevice, ExpectedGraph, parse_si};
pub use report::{LvsReport, MAX_SUMMARY_MISMATCHES, Mismatch, MismatchKind};

use icstudio_netlist::Netlist;
use icstudio_project::{Layout, LayoutError};

/// Error raised by deck compilation, extraction, or matching.
///
/// Deck errors carry the 1-based source line, e.g. `line 3: unknown directive 'x'`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LvsError(pub String);

impl LvsError {
    pub(crate) fn line(line: usize, message: impl Into<String>) -> Self {
        LvsError(format!("line {line}: {}", message.into()))
    }
}

impl std::fmt::Display for LvsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for LvsError {}

impl From<LayoutError> for LvsError {
    fn from(error: LayoutError) -> Self {
        LvsError(format!("invalid layout: {}", error.0))
    }
}

/// Runs LVS: extract the layout, convert the netlist top circuit, and match.
pub fn run(layout: &Layout, netlist: &Netlist, deck: &RuleDeck) -> Result<LvsReport, LvsError> {
    let extraction = extract(layout, deck)?;
    let expected = ExpectedGraph::from_netlist(netlist)?;
    let outcome = matcher::match_graphs(&extraction, &expected, layout.dbu_in_meters);
    let mut mismatches = extraction.conflicts;
    mismatches.extend(outcome.mismatches);
    Ok(LvsReport {
        layout: layout.name.clone(),
        schematic: expected.circuit.clone(),
        matched: outcome.matched && mismatches.is_empty(),
        extracted_devices: extraction.devices.len(),
        expected_devices: expected.devices.len(),
        matched_devices: outcome.matched_devices,
        net_correspondence: outcome.net_correspondence,
        device_correspondence: outcome.device_correspondence,
        mismatches,
    })
}
