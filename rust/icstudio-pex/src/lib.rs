//! Native parasitic extraction (PEX) over the hierarchical layout model,
//! with back-annotated structural netlist output.
//!
//! A deck is a tab-separated text file (`<TAB>` marks a tab):
//!
//! ```text
//! ICSTUDIO_PEX<TAB>1
//! conductor<TAB>M1<TAB>1<TAB>0<TAB>0.1<TAB>1.0
//! contact<TAB>VIA1<TAB>2<TAB>0
//! label<TAB>IN<TAB>5<TAB>0
//! coupling<TAB>M1<TAB>M2<TAB>0.5
//! ```
//!
//! - `conductor` binds a layer/datatype pair to a name, a sheet resistance in
//!   ohms per square, and an area capacitance in femtofarads per square
//!   micrometre.
//! - `contact` binds a layer/datatype pair that connects every shape it
//!   touches (it contributes no parasitics itself).
//! - `label` binds a layer/datatype pair whose shapes name the net they touch.
//! - `coupling` declares a capacitive coupling between two named conductor
//!   layers, in femtofarads per square micrometre of overlap.
//!
//! Names are unique across every directive and a layer/datatype pair is bound
//! to exactly one directive. Blank lines are ignored; every error names the
//! 1-based source line.
//!
//! # Extraction conventions
//!
//! The hierarchy is flattened from the top cell, applying every instance
//! transform, exactly like DRC and LVS. Rectangles and polygons keep their
//! exact form (polygon vertices are transformed exactly) and paths keep their
//! exact stroked footprint. This is a bounded reference implementation,
//! documented rather than silently approximate.
//!
//! Net extraction is identical in spirit to LVS: a union-find merges shapes
//! on the same layer/datatype when they touch or overlap, a contact merges
//! every shape it touches, and a label names the net it touches. A label that
//! touches no shape, spans several disconnected nets, or conflicts with
//! another label on the same net is recorded in [`PexResult::conflicts`]; the
//! deterministic net name is then the first label in sorted order (or `N$<id>`
//! when there is none).
//!
//! For each net, over its conductor shapes (extents in micrometres):
//!
//! - resistance `R = sheet * L / W` where `L` is the longer rectangle extent
//!   and `W` the shorter one (one rectangle contributes along its longer
//!   axis). A polygon uses its exact shoelace area and the longer
//!   bounding-box extent as `L`, with `W = area / L` (the average width): exact
//!   for a rectangle, a documented approximation otherwise. A path uses its
//!   exact centerline length and its width, `R = sheet * length / width`. The
//!   net resistance is the **sum** over its shapes: a bounded series-chain
//!   convention, not a solved resistor network. A conductor shape with `W = 0`
//!   is rejected because its resistance is undefined.
//! - ground capacitance `C = area_cap * area`, with the exact shoelace area
//!   for polygons and the exact footprint area for paths.
//! - coupling capacitance to another net `C = coupling * overlap_area` for
//!   every pair of shapes on the declared conductor layer pair. The overlap is
//!   the exact positive-area intersection: the box overlap for rectangle
//!   pairs, exact Sutherland-Hodgman clipping for rectangle-polygon pairs, the
//!   exact filled intersection area (even-odd fill rule) for polygon pairs,
//!   and the exact sum over the path's convex pieces for path pairs, computed
//!   with exact rational arithmetic. Joint overlaps of the pieces are summed
//!   (documented, like the series convention) and a segment with an irrational
//!   length has irrational vertices and is not counted.
//!
//! Coupling is mutual: a capacitance between nets A and B is listed under both
//! A and B. [`PexResult::total_coupling`] counts every unordered pair once.
//! Net names are the identity keys of the report, so they are assumed distinct
//! (conflicting labels are reported).
//!
//! # Back-annotation
//!
//! [`back_annotate`] rebuilds the netlist as SPICE text and validates it with
//! [`icstudio_netlist::SpiceParser`]. For every net with non-zero parasitics
//! that exists in a circuit it inserts a series resistor from the original net
//! to `<net>#par`, reconnects every original device terminal from the net to
//! `<net>#par`, and attaches the ground and coupling capacitances at the
//! extracted node. Ports keep their original names, so the parasitic sits
//! between the port and the devices. Nets with zero parasitics and nets that
//! do not occur in the netlist are skipped; a coupling capacitor is emitted
//! only when both nets occur in the same circuit. When a net has zero
//! resistance no series resistor is inserted and its parasitics attach to the
//! original net. A `<net>#par` name longer than the 128-byte netlist name
//! limit is an error.
//!
//! No proprietary rule decks or foundry material are used; the deck and the
//! extraction are generic geometric and electrical operations over public
//! GDSII concepts.
//!
//! # Electromagnetic extraction
//!
//! Beyond the deck-based RC extraction the crate carries bounded EM solvers:
//! [`Mesh`] (a capped tensor mesher), [`extract_electrostatic`] (2.5D
//! finite-volume capacitance extraction over a layered dielectric, returning a
//! [`CapacitanceMatrix`]), [`extract_field`] (3D finite-volume capacitance
//! extraction with layered dielectrics and a grounded far boundary),
//! [`solve_mom`] (a planar method-of-moments prototype), [`reduce`]
//! (passivity-aware modal reduction), and [`Em3dSolver`] (a 3D Yee-grid FDTD
//! reference with soft Gaussian sources, point probes, DFT wave impedance, and
//! spectral peak detection). Every solver is a documented reference
//! implementation with explicit caps and first-order numerics; see each module
//! for its bounded approximations.
//!
//! Thermal conduction is the same finite-volume construction on a tensor
//! grid: [`ThermalSolver::steady`] solves `div(k grad T) = -q` over a
//! [`ThermalStack`] with planar [`HeatSource`]s (bottom Dirichlet at ambient,
//! top Robin convection, insulated sides), and [`ThermalSolver::transient`]
//! integrates the same system by backward Euler with the lumped capacity
//! matrix.
//!
//! EM/IR is a resistive network over the same flattened shapes:
//! [`extract_emir_network`] groups them into nets and turns every conductor
//! shape into a resistor, [`solve_emir`] solves one net's static voltage drop
//! and electromigration ratios, [`EmirSolver`] drives the whole layout, and
//! [`black_mttf`] estimates the electromigration lifetime.
//!
//! Reliability and aging continue the same chain: [`ReliabilitySolver`] applies
//! the empirical HCI and BTI power laws to device stress points (with mission
//! profile integration), and [`from_thermal_and_emir`] maps solved EM/IR
//! branches to stress points at the local thermal temperature.
//!
//! Photonics closes the solver classes: [`slab_modes`] solves the TE/TM
//! dispersion of a three-layer slab waveguide by bracketed bisection, and
//! [`Microring`] / [`Mzi`] are the ring and Mach-Zehnder compact models.

mod annotate;
mod deck;
mod electrostatic;
mod em3d;
mod emir;
mod extract;
mod field_pex;
mod linalg;
mod mesh;
mod mom;
mod overlap;
mod photonics;
mod reduce;
mod reliability;
mod report;
mod spef;
mod thermal;

pub use annotate::back_annotate;
pub use deck::{
    ConductorProperties, CouplingSpec, HEADER, LayerSpec, PexRuleDeck, Role, VERSION,
    pex_deck_text_from_extract,
};
pub use electrostatic::{
    CapacitanceMatrix, Conductor, DEFAULT_MAX_ITERATIONS, DEFAULT_TOLERANCE, DielectricLayer, EPS0,
    ElectrostaticExtraction, ElectrostaticOptions, extract_electrostatic,
};
pub use em3d::{
    Amplitude, Boundaries, Boundary, C0, DEFAULT_COURANT, ETA0, Em3dMaterial, Em3dOptions, Em3dRun,
    Em3dSolver, Em3dSource, FieldComponent, MAX_EM3D_CELLS, MU0, ProbeSeries, SpectralPeak, dft,
    run as run_em3d, spectrum_peaks, wave_impedance,
};
pub use emir::{
    BOLTZMANN_EV_PER_K, Branch, EmirAnchor, EmirInjection, EmirNetwork, EmirNode, EmirOptions,
    EmirResistor, EmirResult, EmirSolver, EmirStack, LoadCurrent, Node, black_mttf,
    extract_emir_network, solve_emir,
};
pub use extract::{FlatRect, extract, flatten_rectangles};
pub use field_pex::{FieldExtraction, FieldOptions, MAX_FIELD_CELLS, extract_field};
pub use mesh::{MAX_CELLS, Mesh};
pub use mom::{MomProblem, MomSolution, Panel, solve_mom};
pub use photonics::{
    MAX_SLAB_MODES, Microring, Mzi, Polarization, SLAB_BISECTION_ITERATIONS, SlabMode, slab_modes,
};
pub use reduce::{ReducedModel, reduce};
pub use reliability::{
    BtiModel, DEFAULT_THRESHOLD_V, DeviceKind, DeviceReport, DeviceStress, HciModel,
    REFERENCE_CHANNEL_CONDUCTANCE_S, ReliabilityParameters, ReliabilityResult, ReliabilitySolver,
    from_emir, from_thermal_and_emir, temperature_at,
};
pub use report::{MAX_SUMMARY_NETS, NetParasitic, PexReport, PexResult};
pub use spef::to_spef;
pub use thermal::{
    HeatSource, MAX_SAMPLED_FIELDS, MAX_THERMAL_NODES, MAX_TRANSIENT_STEPS, ThermalGrid,
    ThermalLayer, ThermalResult, ThermalSolver, ThermalStack, TransientThermalResult,
};

use icstudio_project::LayoutError;

/// Error raised by deck compilation, extraction, or back-annotation.
///
/// Deck errors carry the 1-based source line, e.g.
/// `line 3: unknown layer 'M9'`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PexError(pub String);

impl PexError {
    pub(crate) fn line(line: usize, message: impl Into<String>) -> Self {
        PexError(format!("line {line}: {}", message.into()))
    }
}

impl std::fmt::Display for PexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PexError {}

impl From<LayoutError> for PexError {
    fn from(error: LayoutError) -> Self {
        PexError(format!("invalid layout: {}", error.0))
    }
}

impl From<icstudio_geometry::GeometryError> for PexError {
    fn from(error: icstudio_geometry::GeometryError) -> Self {
        PexError(format!("exact geometry: {error}"))
    }
}

impl From<icstudio_netlist::NetlistError> for PexError {
    fn from(error: icstudio_netlist::NetlistError) -> Self {
        PexError(error.0)
    }
}
