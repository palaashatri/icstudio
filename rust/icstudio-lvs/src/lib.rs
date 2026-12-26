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
//! pdiffusion<TAB>PDIFF<TAB>8<TAB>0
//! ndiffusion<TAB>NDIFF<TAB>9<TAB>0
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
//! merges every shape it touches, or only the layers the deck lists for it.
//! Diffusion is cut by every gate before the
//! union — by rectangle subtraction for rectangle pairs, and by an exact
//! y-slab decomposition into rational trapezoids when shapes are polygons or
//! Manhattan/Pythagorean paths — because the channel under a gate is not a
//! conductor, so the two sides of a MOSFET stay separate nets. Uncut paths
//! preserve their exact stroked geometry, and only irrational diagonal paths
//! with touching intersections use bounding-rectangle cutting/overlap (gated on
//! exact touching). Resistor bodies and capacitor markers
//! are devices, not conductors: they never merge the nets they touch.
//! P-type (`pdiffusion`) and n-type (`ndiffusion`) diode material is cut by
//! the opposite material the same three ways, so a junction overlap belongs
//! to neither conducting piece and each shape's exclusive remainder keeps
//! its own net.
//!
//! A MOSFET is one connected region where gate material overlaps diffusion;
//! shapes of one layer that touch count as one, and a gate crossing a
//! diffusion twice gives two transistors. Current flows between the two sides
//! that have diffusion (across the shorter extent when both do): `W` is the
//! channel's extent across the current and `L` its exact area divided by `W`,
//! quantized to the nearest database unit. The lower-coordinate side is
//! reported as `drain` and the higher as `source` (matching accepts the
//! symmetric swap); they may share a net, but must not still be joined
//! through diffusion. The `bulk` terminal is not extracted (no body-contact
//! geometry is modelled), so the netlist's bulk net is left unconstrained.
//!
//! Matching first looks for an exact correspondence by colour refinement,
//! also with the internal nodes of split series stacks joined, and verifies
//! every connection, label, port and parameter. Failing that, a scored search
//! produces the diagnosis.
//!
//! When the deck declares an `nwell` layer, a channel the wells cover is
//! PMOS, one they miss is NMOS, one they partly cover is a mismatch, and a
//! netlist transistor only pairs with a layout transistor of its type. The
//! netlist type comes from a deck `model` line or a model named `nmos` or
//! `pmos`; any other model is a mismatch. Without `nwell`, type is not
//! checked.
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
//! A diode is one `pdiffusion` shape overlapping one `ndiffusion` shape
//! with positive area: the overlap is the junction. The `anode` terminal
//! is the net of the p-type shape's exclusive pieces participating in
//! this junction (what remains after the n-type shapes are cut out,
//! restricted to the pieces touching the junction) and `cathode`
//! likewise for n-type, provided those participating pieces all resolve
//! to one and the same net. Polarity follows the deck material role,
//! never coordinates, so a rotated instance keeps its assignment. A
//! pair with no participating exclusive piece on a side, with
//! participating pieces on several nets, or with both sides already on
//! one net (shorted junction) is not recognised — no device is
//! produced, exactly as for an unrecognised resistor/capacitor/MOSFET
//! shape, and never a coordinate guess. Recognition is per junction
//! pair: a shape overlapping several opposite shapes yields one diode
//! per pair, and an exclusive remainder piece participating only in
//! another junction does not veto this one. A diode
//! carries no model (no single deck binding is the SPICE model) and no
//! W/L/value: its junction area is not compared against the netlist
//! `area=` parameter, which is a dimensionless saturation-current scaler
//! rather than an area in m² (see the `netlist` module).
//!
//! # Labels
//!
//! A `text<TAB>CONDUCTOR<TAB>LAYER<TAB>TEXTTYPE` line names a net from the
//! top cell's GDSII text labels on that layer. Separately, the `label`
//! directive declares a net name: every flattened shape on that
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
//! units with a 5% relative tolerance. Symmetric two-terminal devices
//! (R/C) match by kind and terminal-net correspondence in either
//! orientation, and a value outside the
//! tolerance is reported as a `parameter_mismatch` while a contradictory
//! terminal connection is reported as a `net_mismatch`.
//!
//! Diodes are part of both graphs and match ordered-only: the netlist
//! (anode, cathode) order must agree with the junction-material assignment
//! on the layout side, the swap alignment offered for MOSFETs and R/C is
//! never offered for a diode, and the net signatures are role-aware for
//! diode terminals (`diode@anode` vs `diode@cathode`). Reversing a netlist
//! diode against labelled nets therefore fails named (the crossed pairing
//! scores below leaving both diodes unpaired, so it reports
//! `extra_device`/`missing_device` for them), never a silent pass.
//! A diode is scored by kind and ordered net agreement only: its model
//! name is reported in mismatch JSON but never compared (no kind compares
//! model names), and `area=` is not compared at all (see the `netlist`
//! module). A `matched` result verifies the recognised
//! MOSFET/resistor/capacitor/diode subset; shapes no recogniser claims
//! (including a junction without a participating exclusive net on a
//! side) produce no extracted device, so a netlist diode over such a
//! junction reports
//! `missing_device` through the ordinary device counts.
//!
//! # Skeleton decks from Magic cifintech (`calma`)
//!
//! [`lvs_deck_text_from_calma`] generates a partial skeleton deck from
//! the `calma NAME LAYER DATATYPE` lines of a Magic cifintech file
//! (verified shape: `calma DIFF 65 20`, `calma POLY 66 20`,
//! `calma CONT 66 44`, `calma LI 67 20`, `calma MET1 68 20` ...
//! `calma RDL 74 20` in sky130A). It binds only the masks in its fixed
//! table (conductors LI/MET1-5/RDL, contacts CONT/MCON/VIA1-4, gate
//! POLY, diff DIFF) that are present in the input, and is partial by
//! construction: cifintech derivations are not evaluated, so derived
//! types (ndiff/pdiff/taps) are unsupported and no
//! `pdiffusion`/`ndiffusion`/`label`/`resistor`/`capacitor` binding is
//! emitted; polarity, bulk, and model names are unchecked (bulk is
//! never extracted, see above); and W/L comparison keeps the
//! extractor's existing axis convention. See the generator's own
//! documentation for malformed-line, duplicate, and empty-input
//! refusals. A generated deck compiles exactly like a hand-written
//! one and hashes identically for run-id purposes.
//!
//! No proprietary rule decks or foundry material are used; the deck and the
//! extraction are generic geometric operations over public GDSII concepts.

mod deck;
mod extract;
mod iso;
mod matcher;
mod netlist;
mod report;

pub use deck::{
    HEADER, LayerSpec, Polarity, Role, RuleDeck, TextBinding, VERSION, lvs_deck_text_from_calma,
};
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
    run_scaled(layout, netlist, deck, 1.0)
}

/// [`run`] for a netlist whose transistor `w` and `l` are in units of `scale`
/// metres, as foundry netlists written in micrometres are (SPICE
/// `.option scale`).
pub fn run_scaled(
    layout: &Layout,
    netlist: &Netlist,
    deck: &RuleDeck,
    scale: f64,
) -> Result<LvsReport, LvsError> {
    let extraction = extract(layout, deck)?;
    // As foundry netlist files do, prefer the circuit named like the cell.
    let top = if netlist.circuits().contains_key(&layout.top) {
        &layout.top
    } else {
        netlist.top()
    };
    let mut expected = ExpectedGraph::from_circuit(netlist, top)?;
    if !(scale.is_finite() && scale > 0.0) {
        return Err(LvsError(format!("netlist scale {scale} is not positive")));
    }
    for device in &mut expected.devices {
        device.width = device.width.map(|width| width * scale);
        device.length = device.length.map(|length| length * scale);
        if [device.width, device.length]
            .iter()
            .flatten()
            .any(|size| !size.is_finite())
        {
            return Err(LvsError(format!(
                "netlist device '{}' is not finite at scale {scale}",
                device.name
            )));
        }
    }
    let mut unknown = Vec::new();
    if !deck.indices(Role::Nwell).is_empty() {
        for device in &mut expected.devices {
            if device.kind != icstudio_netlist::DeviceKind::Mosfet {
                continue;
            }
            device.polarity = deck.polarity(&device.model);
            if device.polarity.is_none() {
                unknown.push(Mismatch::new(
                    MismatchKind::ParameterMismatch,
                    format!(
                        "netlist device '{}': model '{}' has no declared polarity; add a deck line 'model<TAB>{}<TAB>nmos|pmos'",
                        device.name, device.model, device.model
                    ),
                    None,
                    Some(device.to_json()),
                ));
            }
        }
    }
    let outcome = matcher::match_graphs(&extraction, &expected, layout.dbu_in_meters);
    let mut mismatches = extraction.conflicts;
    mismatches.extend(unknown);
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
