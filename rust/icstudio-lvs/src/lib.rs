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
//! resistor<TAB>RPOLY<TAB>6<TAB>0<TAB>100
//! capacitor<TAB>CMIM<TAB>7<TAB>0<TAB>1000
//! ```
//!
//! # Extraction conventions
//!
//! The hierarchy is flattened from the top cell, applying every instance
//! transform. Polygons keep their exact vertices and paths their exact
//! stroked footprint, so connectivity is decided by exact shape
//! intersection/touching (closed sets: a shared edge or corner counts): a
//! shape meeting only a polygon's bounding rectangle, such as one in the
//! notch of an L, does not join that polygon's net. Rectangles stay on the
//! exact rectangle predicates. Connectivity is a union-find: shapes on the
//! same layer/datatype merge when they touch or overlap, and a contact
//! merges every shape it touches. Diffusion is cut by every gate before the
//! union — by rectangle subtraction for rectangle pairs, and by an exact
//! y-slab decomposition into rational trapezoids when the diffusion or a
//! gate is a polygon — because the channel under a gate is not a conductor,
//! so the two sides of a MOSFET stay separate nets. A path diffusion or
//! path gate falls back to bounding-rectangle cutting and overlap for
//! device recognition (bounded case). Resistor bodies and capacitor markers
//! are devices, not conductors: they never merge the nets they touch.
//!
//! A MOSFET is one gate overlapping one diffusion shape. For rectangles the
//! overlap is the channel: `L = min(extent_x, extent_y)` and
//! `W = max(extent_x, extent_y)` in database units. When either shape is a
//! polygon, the channel is the exact intersection region: `W` is its exact
//! extent along the wide axis and `L` its exact intersection area divided
//! by `W`, quantized to the nearest database unit (identical to the
//! rectangle extents for a rectangular overlap). The diffusion is split
//! along the thin axis; the lower-coordinate side is reported as `drain`
//! and the higher as `source` (matching accepts the symmetric swap). The
//! `bulk` terminal is not extracted (no body-contact geometry is modelled);
//! the netlist's bulk net is left unconstrained during matching.
//!
//! A resistor is one shape on a `resistor` layer. Its longer axis is the
//! length `L` and the shorter axis the width `W` (ties along X). The two end
//! terminals are the nearest touching shapes at or beyond each end edge, and
//! the value is `SHEET_OHMS * L / W` in ohms, where `L` and `W` are converted
//! from database units to micrometres with the layout database unit (the
//! ratio is unit-independent). Ends that are not approached from outside the
//! body yield no device.
//!
//! A capacitor needs a shape on a `capacitor` layer as its marker. Every pair
//! of conducting shapes that overlap both the marker and each other, on
//! different nets, contributes `FF_PER_UM2 * area` femtofarads where `area` is
//! the plate overlap inside the marker (exact for rectangle/polygon plates
//! and markers), in square micrometres; overlaps
//! between the same net pair are summed. When no plates overlap, a marker
//! overlapping exactly two nets contributes its own area instead. Values are
//! reported in farads. Capacitors on the same net pair under different
//! markers are not merged.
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
//! net names, model, W/L, and R/C value parsed with the SPICE value rules).
//! Net correspondence starts from labels/ports, refines by device signature,
//! then backtracks over small graphs; W/L and R/C values are compared in SI
//! units with a 5% relative tolerance. Two-terminal devices match by kind and
//! terminal-net correspondence in either orientation, and a value outside the
//! tolerance is reported as a `parameter_mismatch` while a contradictory
//! terminal connection is reported as a `net_mismatch`.
//!
//! Diodes are part of neither graph: the netlist side drops them (see
//! the `netlist` module) because layout extraction recognises no diode
//! device — there is no diode deck role, no anode/cathode terminal
//! role, and no junction recognition — to pair them with. A `matched`
//! result therefore verifies only the MOSFET/resistor/capacitor subset
//! of a netlist that also contains diodes, and reversing a netlist
//! diode's terminals changes no count, correspondence, or mismatch in
//! the report. The report carries no excluded-device count or flag;
//! the omission is observable only through the device counts.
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
