//! gpui-kit workbench shell for ICStudio.
//!
//! Presentation only. Authoritative engineering state is read-only here; it is
//! not owned by the UI. See ADR-0002 for the migration boundary.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::markers::{
    Marker, MarkerAnchor, MarkerDb, MarkerFilter, MarkerGeometry, MarkerId, MarkerSource,
    RunProvenance, Severity,
};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::{
    AppContext, Bounds, ClickEvent, Context, Entity, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Render,
    Role, ScrollEvent, SharedString, StatefulInteractiveElement, Styled, TestSupportExt, Toggled,
    Window, canvas as paint_canvas, div, point, quad, size,
};
use icstudio_connectivity::{
    DevicePin, ErcNetlist, ErcReport, ErcRules, Net as ErcNet, PinDirection as ErcPinDirection,
    PinMap, Port, Terminal, check as erc_check,
};
use icstudio_drc::DrcReport;
use icstudio_lvs::LvsReport;
use icstudio_models::{PcellCache, PcellRegistry};
use icstudio_pdk::{DevicePackage, DisplayCodec, DisplayResources};
use icstudio_project::{
    Geometry, Layout, LayoutShape, LayoutStore, LayoutStoreError, LinkKind, Rect as LayoutRect,
    Transform as LayoutTransform, ViewLink, ViewLinks,
};
use icstudio_results::{
    ResultSet, ResultStore, float_signals_to_vcd_trace, rasterize_waveform, read_vcd, write_csv,
    write_png, write_vcd,
};
use icstudio_schematic::{
    DeviceKind, Instance, Master, NetLabel, PatchOp, PinBinding, PinDirection, PinRef, PinShape,
    SCHEMATIC_GRID, Schematic, SchematicError, SchematicPatch, SchematicStore, Symbol, SymbolError,
    SymbolPatch, SymbolPatchOp, SymbolPin, SymbolShape, SymbolStore, Wire,
};
use icstudio_spice::{SimulationRequest, SimulationSummary};

use crate::design_system::{
    self as ds, LIGHT_PALETTE as palette, METRICS as metrics, RADII as radii, SPACING as space,
    TYPOGRAPHY as type_, ink, wash,
};
use crate::draw_list::{FLIGHT_LINE_WIDTH, layer_color_with_display, layer_display_name};
use crate::layout_edit::{
    ChopAxis, LayoutOperation, StretchEdge, apply_layout_operation as edit_layout,
    first_touching_neighbor, instance_transform, mirrored_transform, path_shape, pcell_top_bounds,
    polygon_shape, rectangle_center, rectangle_of, rectangle_shape, rotated_transform, snap_dbu,
    snap_point, transform_name, via_shape,
};
use crate::layout_scene::{
    LayoutScene, MAX_DEPTH, Point as LayoutPoint, Rect as CanvasRect, SceneGeometry, ShapeKey,
    ShapeRef, Viewport, layout_bounds,
};
use crate::project::{ObjectId, ProjectSnapshot, ProjectStore};
use crate::review::{
    self, Disposition, FindingId, IssueDraft, ReviewArtifact, ReviewState,
    Severity as ReviewSeverity,
};
use crate::schematic_scene::{
    PIN_RADIUS, PinSide, Point as ScenePoint, SceneBusGlyph, SceneInstance, SceneLabel, ScenePin,
    SchematicScene, SymbolShape as DeviceShape, WireSegment, canvas_position_to_ir,
    ir_position_to_canvas, orthogonal_wire_points, voltage_text,
};
use crate::staged::{CommonField, FieldKind, StagedEdit, common_field, infer_kind};
use crate::symbol_scene::{
    ScenePin as SymbolScenePin, SceneShape as SymbolSceneShape, SceneShapeKind, SymbolElement,
    SymbolScene,
};
use crate::waveform_measure::{MeasurementTemplate, preview as measurement_preview};
use crate::waveform_view::{
    CursorId, CursorSnap, LayoutMode, PLOT_PADDING, ScaleMode, StripRange, WaveformPoint,
    WaveformView, smith_grid,
};
use crate::workspace::{Activity, Dock, PanelKind, Workspace, WorkspaceFile};

/// Placeholder text shown in the empty engineering canvas.
pub const CANVAS_PLACEHOLDER: &str =
    "Open a schematic, layout, or result set to render it on this canvas";
/// Title of the application.
pub const APP_TITLE: &str = "ICStudio";
/// Maximum DRC markers listed and overlaid by the marker browser.
pub const MAX_DRC_MARKERS: usize = 200;
/// Directory of persisted DRC reports under a project root.
const DRC_DIRECTORY: &str = ".icstudio/drc";
/// Directory of persisted result sets under a project root.
const RESULTS_DIRECTORY: &str = ".icstudio/results";
/// File name of a persisted DRC report.
const DRC_REPORT_FILE: &str = "report.json";
/// Length of a pin created from the symbol editor form, in database units.
const DEFAULT_SYMBOL_PIN_LENGTH: i64 = 100;

/// What a hierarchy row points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionKind {
    Library,
    Cell,
    View,
}

impl SelectionKind {
    fn label(self) -> &'static str {
        match self {
            SelectionKind::Library => "library",
            SelectionKind::Cell => "cell",
            SelectionKind::View => "view",
        }
    }
}

/// UI-only selection of an object in the open snapshot.
///
/// The snapshot remains authoritative; this only remembers which object the
/// inspector should describe.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Selection {
    kind: SelectionKind,
    name: String,
    /// Slash-joined path from the library, used by the breadcrumb.
    path: String,
    id: ObjectId,
}

/// Design files stored under the project root beside the project database.
///
/// The project DB holds libraries/cells/views as metadata; schematics,
/// layouts, result sets and DRC runs are separate stores, so the Hierarchy
/// panel lists them by name from here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct StoredDesigns {
    schematics: Vec<String>,
    layouts: Vec<String>,
    symbols: Vec<String>,
    results: Vec<String>,
    drc_runs: Vec<String>,
    /// First listing error, shown in the Hierarchy panel.
    error: Option<String>,
}

impl StoredDesigns {
    /// Whether every store is empty.
    fn is_empty(&self) -> bool {
        self.schematics.is_empty()
            && self.layouts.is_empty()
            && self.symbols.is_empty()
            && self.results.is_empty()
            && self.drc_runs.is_empty()
    }

    /// Total stored design files.
    fn total(&self) -> usize {
        self.schematics.len()
            + self.layouts.len()
            + self.symbols.len()
            + self.results.len()
            + self.drc_runs.len()
    }
}

/// One kind of stored design file listed in the Hierarchy panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoredKind {
    Schematic,
    Layout,
    Symbol,
    Results,
    Drc,
}

impl StoredKind {
    /// Kinds in display order.
    const ALL: [StoredKind; 5] = [
        StoredKind::Schematic,
        StoredKind::Layout,
        StoredKind::Symbol,
        StoredKind::Results,
        StoredKind::Drc,
    ];

    /// Visible name of the store.
    fn label(self) -> &'static str {
        match self {
            StoredKind::Schematic => "schematic",
            StoredKind::Layout => "layout",
            StoredKind::Symbol => "symbol",
            StoredKind::Results => "results",
            StoredKind::Drc => "DRC",
        }
    }

    /// Names stored for this kind, in sorted order.
    fn names(self, stored: &StoredDesigns) -> &[String] {
        match self {
            StoredKind::Schematic => &stored.schematics,
            StoredKind::Layout => &stored.layouts,
            StoredKind::Symbol => &stored.symbols,
            StoredKind::Results => &stored.results,
            StoredKind::Drc => &stored.drc_runs,
        }
    }

    /// Element-id prefix of rows for this kind.
    fn id_prefix(self) -> &'static str {
        match self {
            StoredKind::Schematic => "schematic",
            StoredKind::Layout => "layout",
            StoredKind::Symbol => "symbol",
            StoredKind::Results => "results",
            StoredKind::Drc => "drc",
        }
    }
}

/// Schematic canvas state: the laid-out scene plus the selected instances.
struct SchematicCanvas {
    scene: SchematicScene,
    /// Tool mode owned by this canvas.
    mode: CanvasMode,
    /// Ordered selection set with a primary entry (shift-click adds, plain
    /// click replaces).
    selected: SelectionSet,
    /// Editable store binding; `None` for a read-only schematic.
    session: Option<SchematicSession>,
    /// The schematic itself when it did not come from a store. Move-mode
    /// nudges for these ephemeral schematics keep the legacy placement
    /// sidecar path (there is no store revision to save an IR position
    /// against); the scene still applies IR > sidecar > grid precedence.
    ephemeral: Option<Schematic>,
    /// Last simulation summary, kept for the inspector and pin annotations.
    simulation: Option<SimulationSummary>,
    /// Explicit canvas positions from the UI placement sidecar, persisted
    /// as UI session state. Shadowed per-instance by IR positions.
    placements: BTreeMap<String, ScenePoint>,
    /// Index into the scene labels of the selected net label, if any.
    selected_label: Option<usize>,
    /// Selected schematic pins as `(instance, pin index)`, in selection
    /// order. Selecting a bus glyph fills this with all of the glyph's
    /// bit pins; clicking one bit pin in Select mode replaces it with
    /// that single pin. Instance and label selection clear it, and it
    /// clears them, so at most one selection kind is active.
    selected_pins: Vec<(String, usize)>,
}

impl SchematicCanvas {
    /// The selected instance when exactly one is selected.
    fn selected_one(&self) -> Option<&str> {
        self.selected.selected_one()
    }

    /// Whether `name` is selected.
    fn is_selected(&self, name: &str) -> bool {
        self.selected.contains(name)
    }

    /// Replaces the selection with one instance.
    fn select_only(&mut self, name: &str) {
        self.selected.select_only(name);
    }

    /// Adds or removes one instance from the selection (shift-click).
    fn toggle_selected(&mut self, name: &str) {
        self.selected.toggle(name);
    }

    /// Whether the pin `(instance, index)` is pin-selected.
    fn pin_selected(&self, instance: &str, index: usize) -> bool {
        self.selected_pins
            .iter()
            .any(|(name, pin)| name == instance && *pin == index)
    }

    /// Whether every bit pin of `glyph` is pin-selected (the state a
    /// bus-glyph click produces).
    fn bus_glyph_selected(&self, glyph: &SceneBusGlyph) -> bool {
        !glyph.pin_indices().is_empty()
            && glyph
                .pin_indices()
                .iter()
                .all(|index| self.pin_selected(glyph.instance(), *index))
    }

    /// Inspector text for the pin selection: the bus glyph when the
    /// selected pins are exactly one glyph's bit pins, the single pin
    /// otherwise.
    fn pin_selection_text(&self) -> Option<String> {
        if self.selected_pins.is_empty() {
            return None;
        }
        if let Some(glyph) = self.scene.bus_glyphs().iter().find(|glyph| {
            glyph.pin_indices().len() == self.selected_pins.len()
                && glyph
                    .pin_indices()
                    .iter()
                    .zip(self.selected_pins.iter())
                    .all(|(index, (name, pin))| name == glyph.instance() && pin == index)
        }) {
            return Some(format!(
                "bus {} {} ({} pins)",
                glyph.instance(),
                glyph.label(),
                glyph.pin_indices().len()
            ));
        }
        if self.selected_pins.len() == 1 {
            let (instance, index) = &self.selected_pins[0];
            let terminal = self
                .scene
                .instance(instance)
                .and_then(|placed| placed.pins().get(*index))
                .map(|pin| pin.terminal().to_string());
            return Some(match terminal {
                Some(terminal) => format!("pin {instance}.{index} {terminal}"),
                None => format!("pin {instance}.{index}"),
            });
        }
        Some(format!("{} pins selected", self.selected_pins.len()))
    }
}

/// One multi-edit target: several objects of one canvas kind.
#[derive(Debug, Clone, PartialEq, Eq)]
enum MultiTarget {
    /// Selected schematic instances by name.
    Schematic(Vec<String>),
    /// Selected layout shapes by key.
    Layout(Vec<ShapeKey>),
    /// Selected symbol pins by name.
    Symbol(Vec<String>),
}

impl MultiTarget {
    /// Visible kind text.
    fn label(&self) -> String {
        match self {
            MultiTarget::Schematic(names) => format!("{} schematic instances", names.len()),
            MultiTarget::Layout(keys) => format!("{} layout shapes", keys.len()),
            MultiTarget::Symbol(names) => format!("{} symbol pins", names.len()),
        }
    }
}

/// Which canvas owns the mode chip when more than one is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveCanvas {
    /// The schematic canvas.
    Schematic,
    /// The layout canvas.
    Layout,
}

/// One ruler endpoint: canvas pixels for drawing, engineering units for the
/// numeric readout.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MeasurePoint {
    /// Canvas-local pixel position.
    local: (f32, f32),
    /// Position in the canvas's engineering units (scene units or dbu).
    engineering: (f32, f32),
}

/// Numeric ruler readout of two engineering points.
fn measure_text(start: (f32, f32), end: (f32, f32)) -> String {
    let delta_x = (end.0 - start.0).abs();
    let delta_y = (end.1 - start.1).abs();
    let distance = (delta_x * delta_x + delta_y * delta_y).sqrt();
    format!("{delta_x:.1} \u{00d7} {delta_y:.1} \u{00b7} d {distance:.1}")
}

/// Zoom and pan of a canvas, applied to scene coordinates at paint time.
///
/// Scene coordinates are the deterministic layout produced by
/// [`SchematicScene`]; the viewport is a pure view transform, so it never
/// touches the authoritative schematic or layout.
#[derive(Debug, Clone, Copy, PartialEq)]
struct CanvasViewport {
    /// Scale factor; 1.0 is the scene's natural size.
    zoom: f32,
    /// Canvas-pixel offset of scene origin, horizontal.
    pan_x: f32,
    /// Canvas-pixel offset of scene origin, vertical.
    pan_y: f32,
}

impl Default for CanvasViewport {
    fn default() -> Self {
        CanvasViewport {
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
        }
    }
}

impl CanvasViewport {
    /// Maps a scene point to canvas pixels.
    fn map(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.zoom + self.pan_x, y * self.zoom + self.pan_y)
    }

    /// Maps a scene length to canvas pixels.
    fn map_len(&self, value: f32) -> f32 {
        value * self.zoom
    }

    /// Maps a canvas pixel back to scene coordinates.
    fn unmap(&self, x: f32, y: f32) -> (f32, f32) {
        ((x - self.pan_x) / self.zoom, (y - self.pan_y) / self.zoom)
    }

    /// Multiplies the zoom, clamped to the design-system limits.
    fn zoom_by(&mut self, factor: f32) {
        self.zoom = (self.zoom * factor).clamp(ds::zoom::MIN, ds::zoom::MAX);
    }

    /// Translates the scene inside the canvas.
    fn pan_by(&mut self, dx: f32, dy: f32) {
        self.pan_x += dx;
        self.pan_y += dy;
    }

    /// Zoom as a whole percentage for the status bar.
    fn percent(&self) -> u32 {
        (self.zoom * 100.0).round() as u32
    }
}

/// An in-progress rubber-band rectangle in scene coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Marquee {
    start: (f32, f32),
    current: (f32, f32),
}

impl Marquee {
    /// Normalised rectangle: origin, width, height.
    fn rect(&self) -> (f32, f32, f32, f32) {
        let x = self.start.0.min(self.current.0);
        let y = self.start.1.min(self.current.1);
        (
            x,
            y,
            (self.start.0 - self.current.0).abs(),
            (self.start.1 - self.current.1).abs(),
        )
    }

    /// Whether a scene rectangle intersects the band.
    fn intersects(&self, x: f32, y: f32, width: f32, height: f32) -> bool {
        let (bx, by, bw, bh) = self.rect();
        x < bx + bw && x + width > bx && y < by + bh && y + height > by
    }
}

/// An in-progress Move-mode drag of one schematic instance, in scene
/// coordinates.
///
/// gpui-kit 0.12 has no canvas drag gesture with cancellation: its
/// `on_drag`/`on_drag_move` API carries drag-and-drop payloads between
/// elements and offers no Esc-cancel hook, so the workbench tracks the
/// pointer manually with `on_mouse_down`/`on_mouse_move`/`on_mouse_up`
/// (the same pattern as the rubber-band marquee). The preview is repainted
/// through [`SchematicScene::layout_with_preview`]; nothing is committed
/// to the store until the pointer is released.
#[derive(Debug, Clone, PartialEq)]
struct DragMove {
    /// Instance being dragged.
    name: String,
    /// Pointer scene position minus the instance origin, at grab time.
    grab_offset: (f32, f32),
    /// Instance canvas origin when the drag started.
    original: ScenePoint,
    /// Current snapped preview origin (canvas coordinates).
    preview: ScenePoint,
    /// Pointer scene position when the drag started.
    start_pointer: (f32, f32),
    /// Whether the pointer moved past the click jitter threshold.
    moved: bool,
}

/// An in-progress press-drag-release wire gesture, in scene coordinates.
#[derive(Debug, Clone, PartialEq)]
struct WireDrag {
    /// Pin the press landed on: (instance name, pin index).
    from: (String, usize),
    /// Scene position where the press started.
    start: (f32, f32),
    /// Latest pointer scene position.
    current: (f32, f32),
}

/// Inline net-label editor opened by double-clicking empty canvas.
#[derive(Debug, Clone, PartialEq)]
struct LabelEdit {
    /// Scene anchor point.
    scene: (f32, f32),
    /// Canvas-local pixel position of the editor.
    local: (f32, f32),
    /// IR anchor the committed label will carry (canvas units minus the
    /// scene margin, unrounded to the instance grid: label anchors are
    /// bounded but not grid-snapped).
    ir: (i64, i64),
}

/// One device offered by the schematic palette.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DevicePalette {
    /// Two-terminal resistor.
    Resistor,
    /// Two-terminal capacitor.
    Capacitor,
    /// Two-terminal voltage source (second terminal grounded).
    VoltageSource,
    /// Four-terminal MOSFET.
    Mosfet,
    /// Subcircuit instance.
    Subcircuit,
}

impl DevicePalette {
    /// Palette entries in display order.
    const ALL: [DevicePalette; 5] = [
        DevicePalette::Resistor,
        DevicePalette::Capacitor,
        DevicePalette::VoltageSource,
        DevicePalette::Mosfet,
        DevicePalette::Subcircuit,
    ];

    /// Short glyph shown on the palette button.
    fn glyph(self) -> &'static str {
        match self {
            DevicePalette::Resistor => "R",
            DevicePalette::Capacitor => "C",
            DevicePalette::VoltageSource => "V",
            DevicePalette::Mosfet => "M",
            DevicePalette::Subcircuit => "X",
        }
    }

    /// Accessible name of the palette button.
    fn label(self) -> &'static str {
        match self {
            DevicePalette::Resistor => "Place resistor",
            DevicePalette::Capacitor => "Place capacitor",
            DevicePalette::VoltageSource => "Place voltage source",
            DevicePalette::Mosfet => "Place MOSFET",
            DevicePalette::Subcircuit => "Place subcircuit",
        }
    }

    /// Stable element id of the palette button.
    fn id(self) -> &'static str {
        match self {
            DevicePalette::Resistor => "palette-r",
            DevicePalette::Capacitor => "palette-c",
            DevicePalette::VoltageSource => "palette-v",
            DevicePalette::Mosfet => "palette-mos",
            DevicePalette::Subcircuit => "palette-subckt",
        }
    }

    /// Instance-name prefix of the device class.
    fn prefix(self) -> &'static str {
        match self {
            DevicePalette::Resistor => "R",
            DevicePalette::Capacitor => "C",
            DevicePalette::VoltageSource => "V",
            DevicePalette::Mosfet => "M",
            DevicePalette::Subcircuit => "X",
        }
    }

    /// Master of a newly placed instance.
    fn master(self) -> Master {
        match self {
            DevicePalette::Resistor => Master::Primitive(DeviceKind::Resistor),
            DevicePalette::Capacitor => Master::Primitive(DeviceKind::Capacitor),
            DevicePalette::VoltageSource => Master::Primitive(DeviceKind::VoltageSource),
            DevicePalette::Mosfet => Master::Primitive(DeviceKind::Mosfet),
            DevicePalette::Subcircuit => Master::Subcircuit("inv".to_string()),
        }
    }

    /// Terminal nets of a newly placed instance.
    ///
    /// Nets are named after the instance so a fresh device never connects to
    /// anything by accident; the pin-to-pin wire tool then merges nets on
    /// purpose. The voltage source's negative terminal is the shared ground.
    fn terminals(self, name: &str) -> Vec<String> {
        match self {
            DevicePalette::Resistor | DevicePalette::Capacitor => {
                vec![format!("{name}_1"), format!("{name}_2")]
            }
            DevicePalette::VoltageSource => vec![format!("{name}_p"), "0".to_string()],
            DevicePalette::Mosfet => vec![
                format!("{name}_d"),
                format!("{name}_g"),
                format!("{name}_s"),
                format!("{name}_b"),
            ],
            DevicePalette::Subcircuit => vec![format!("{name}_a"), format!("{name}_y")],
        }
    }

    /// Model or value of a newly placed instance.
    fn model(self) -> &'static str {
        match self {
            DevicePalette::Resistor => "1k",
            DevicePalette::Capacitor => "1p",
            DevicePalette::VoltageSource => "1",
            DevicePalette::Mosfet => "nmos",
            DevicePalette::Subcircuit => "inv",
        }
    }
}

/// Ordered selection set with one primary entry.
///
/// Order is the order objects were added; the primary entry is the most
/// recently added (or the last survivor of a removal) and drives the
/// inspector. This mirrors the design study's ordered SelectionRef set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct SelectionSet {
    entries: Vec<String>,
    primary: Option<String>,
}

impl SelectionSet {
    /// Number of selected objects.
    fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether `name` is in the set.
    fn contains(&self, name: &str) -> bool {
        self.entries.iter().any(|entry| entry == name)
    }

    /// Entries in insertion order.
    fn iter(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(String::as_str)
    }

    /// The primary entry (most recently added).
    fn primary(&self) -> Option<&str> {
        self.primary.as_deref()
    }

    /// The only entry, when exactly one is selected.
    fn selected_one(&self) -> Option<&str> {
        if self.entries.len() == 1 {
            self.entries.first().map(String::as_str)
        } else {
            None
        }
    }

    /// Replaces the set with one entry.
    fn select_only(&mut self, name: &str) {
        self.entries.clear();
        self.entries.push(name.to_string());
        self.primary = Some(name.to_string());
    }

    /// Adds one entry (deduplicated) and makes it primary.
    fn add(&mut self, name: &str) {
        if !self.contains(name) {
            self.entries.push(name.to_string());
        }
        self.primary = Some(name.to_string());
    }

    /// Adds an entry or removes it when already present (shift-click).
    fn toggle(&mut self, name: &str) {
        if let Some(index) = self.entries.iter().position(|entry| entry == name) {
            self.entries.remove(index);
            if self.primary.as_deref() == Some(name) {
                self.primary = self.entries.last().cloned();
            }
        } else {
            self.add(name);
        }
    }

    /// Keeps only entries accepted by `keep`; a removed primary falls back to
    /// the newest survivor.
    fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) {
        self.entries.retain(|entry| keep(entry));
        if self
            .primary
            .as_ref()
            .is_some_and(|primary| !self.entries.contains(primary))
        {
            self.primary = self.entries.last().cloned();
        }
    }

    /// Empties the set.
    fn clear(&mut self) {
        self.entries.clear();
        self.primary = None;
    }

    /// Adds every name that is not already present (area selection).
    fn extend(&mut self, names: impl IntoIterator<Item = String>) {
        for name in names {
            self.add(&name);
        }
    }
}

/// What the layout canvas has selected.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LayoutSelection {
    /// One flattened shape at its full hierarchy path.
    Shape(ShapeKey),
    /// One instance occurrence, by path from the top cell.
    Instance(Vec<String>),
}

impl LayoutSelection {
    /// The selected shape key, when a shape is selected.
    fn shape(&self) -> Option<&ShapeKey> {
        match self {
            LayoutSelection::Shape(key) => Some(key),
            LayoutSelection::Instance(_) => None,
        }
    }
}

/// How canvas clicks resolve through the layout hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HierarchyMode {
    /// Select top-level objects only: a click inside an instance selects the
    /// top-level instance occurrence (KLayout's editing default).
    TopLevel,
    /// Probe through instances: a click selects the leaf shape.
    Through,
}

impl HierarchyMode {
    /// Visible state text.
    fn label(self) -> &'static str {
        match self {
            HierarchyMode::TopLevel => "Top level",
            HierarchyMode::Through => "Through",
        }
    }

    /// The other mode.
    fn toggled(self) -> Self {
        match self {
            HierarchyMode::TopLevel => HierarchyMode::Through,
            HierarchyMode::Through => HierarchyMode::TopLevel,
        }
    }
}

/// Eight net-highlight groups, each holding at most one net, plus the active
/// group that receives the next probed net.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HighlightGroups {
    nets: [Option<String>; 8],
    active: usize,
}

impl Default for HighlightGroups {
    fn default() -> Self {
        HighlightGroups {
            nets: std::array::from_fn(|_| None),
            active: 0,
        }
    }
}

impl HighlightGroups {
    /// Number of groups.
    const COUNT: usize = 8;

    /// Net held by `group`.
    fn net(&self, group: usize) -> Option<&str> {
        self.nets.get(group)?.as_deref()
    }

    /// Colour of `group`.
    fn color(&self, group: usize) -> u32 {
        ds::HIGHLIGHT_COLORS[group % ds::HIGHLIGHT_COLORS.len()]
    }

    /// Whether every group is empty.
    fn is_empty(&self) -> bool {
        self.nets.iter().all(Option::is_none)
    }

    /// Group holding `net`, if any.
    fn group_of(&self, net: &str) -> Option<usize> {
        (0..Self::COUNT).find(|group| self.net(*group) == Some(net))
    }

    /// Puts `net` in `group` (idempotent); a net moves out of any previous
    /// group.
    fn set(&mut self, group: usize, net: &str) {
        if group >= Self::COUNT {
            return;
        }
        if self.nets[group].as_deref() == Some(net) {
            return;
        }
        for slot in &mut self.nets {
            if slot.as_deref() == Some(net) {
                *slot = None;
            }
        }
        self.nets[group] = Some(net.to_string());
        self.active = group;
    }

    /// Toggles `net` in `group`: assigning the same net again clears it.
    fn assign(&mut self, group: usize, net: &str) {
        if group >= Self::COUNT {
            return;
        }
        if self.nets[group].as_deref() == Some(net) {
            self.nets[group] = None;
            return;
        }
        self.set(group, net);
    }

    /// Clears one group.
    fn clear(&mut self, group: usize) {
        if let Some(slot) = self.nets.get_mut(group) {
            *slot = None;
        }
    }

    /// Clears every group.
    fn clear_all(&mut self) {
        self.nets = std::array::from_fn(|_| None);
    }

    /// Net of the active group.
    fn active_net(&self) -> Option<&str> {
        self.net(self.active)
    }
}

/// Whether an instance occurrence path (instance names only) is still
/// present in `scene`.
///
/// Scene rows carry `[top, instances...]` paths, so the comparison runs
/// against each row's instance suffix: an occurrence selected by its full
/// instance path (`["mid", "leaf"]`) or by a top-level prefix (`["mid"]`)
/// both match the row that places them.
fn instance_occurrence_present(scene: &LayoutScene, path: &[String]) -> bool {
    scene.instances().iter().any(|row| {
        row.path()
            .get(1..)
            .is_some_and(|suffix| suffix.starts_with(path))
    })
}

/// Resolves a layout shape click under the hierarchy policy.
fn resolve_layout_selection(mode: HierarchyMode, shape: &ShapeRef) -> LayoutSelection {
    match mode {
        HierarchyMode::Through => LayoutSelection::Shape(shape.key()),
        HierarchyMode::TopLevel => match shape.instance_path().first() {
            Some(top) => LayoutSelection::Instance(vec![top.clone()]),
            None => LayoutSelection::Shape(shape.key()),
        },
    }
}

/// Group whose net appears among a layout shape's hierarchy labels.
fn shape_group(groups: &HighlightGroups, shape: &ShapeRef) -> Option<usize> {
    let labels = crate::cross_probe::shape_labels(shape);
    (0..HighlightGroups::COUNT)
        .find(|group| groups.net(*group).is_some_and(|net| labels.contains(net)))
}

/// Parses a single digit 0-7 from a key name.
fn group_key(key: &str) -> Option<usize> {
    let mut characters = key.chars();
    let digit = characters.next()?.to_digit(10)? as usize;
    if characters.next().is_some() || digit >= HighlightGroups::COUNT {
        return None;
    }
    Some(digit)
}

/// Top-level menus of the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    /// Project and application commands.
    File,
    /// Editing commands.
    Edit,
    /// View and zoom commands.
    View,
    /// Simulation commands.
    Simulate,
    /// Documentation.
    Help,
    /// Panel layout, activity presets, and workspaces.
    Workspace,
}

impl Menu {
    /// Menus in display order.
    const ALL: [Menu; 6] = [
        Menu::File,
        Menu::Edit,
        Menu::View,
        Menu::Simulate,
        Menu::Help,
        Menu::Workspace,
    ];

    /// Visible menu text.
    fn label(self) -> &'static str {
        match self {
            Menu::File => "File",
            Menu::Edit => "Edit",
            Menu::View => "View",
            Menu::Simulate => "Simulate",
            Menu::Help => "Help",
            Menu::Workspace => "Workspace",
        }
    }

    /// Stable element id of the menu button.
    fn id(self) -> &'static str {
        match self {
            Menu::File => "menu-file",
            Menu::Edit => "menu-edit",
            Menu::View => "menu-view",
            Menu::Simulate => "menu-simulate",
            Menu::Help => "menu-help",
            Menu::Workspace => "menu-workspace",
        }
    }

    /// Commands listed under this menu.
    fn items(self) -> &'static [MenuAction] {
        match self {
            Menu::File => &[MenuAction::OpenProject],
            Menu::Edit => &[MenuAction::Undo, MenuAction::Redo, MenuAction::Delete],
            Menu::View => &[
                MenuAction::ZoomIn,
                MenuAction::ZoomOut,
                MenuAction::ZoomFit,
                MenuAction::CycleSidebar,
            ],
            Menu::Simulate => &[MenuAction::Simulate],
            Menu::Help => &[MenuAction::ShowHelp],
            Menu::Workspace => &[
                MenuAction::PresetHierarchy,
                MenuAction::PresetDesign,
                MenuAction::PresetVerification,
                MenuAction::PresetWaveform,
                MenuAction::ResetLayout,
            ],
        }
    }
}

/// One command in a menu, the toolbar, or the command palette.
///
/// Every surface dispatches the same value through
/// [`Workbench::menu_action`], so a palette entry can never drift from its
/// button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuAction {
    /// Open a project (the dialog is not wired yet).
    OpenProject,
    /// Undo the last committed edit.
    Undo,
    /// Redo the next committed edit.
    Redo,
    /// Delete the current selection.
    Delete,
    /// Zoom in.
    ZoomIn,
    /// Zoom out.
    ZoomOut,
    /// Reset to the fitted view.
    ZoomFit,
    /// Rotate the left sidebar tab.
    CycleSidebar,
    /// Enter Select mode.
    SelectMode,
    /// Enter Move mode.
    MoveMode,
    /// Enter Wire mode.
    WireMode,
    /// Enter Measure mode.
    MeasureMode,
    /// Enter Probe mode.
    ProbeMode,
    /// Enter Draw mode on the layout canvas.
    DrawMode,
    /// Enter Place mode on the layout canvas (PCell placement).
    PlaceMode,
    /// Apply the Hierarchy activity preset.
    PresetHierarchy,
    /// Apply the Design activity preset.
    PresetDesign,
    /// Apply the Verification activity preset.
    PresetVerification,
    /// Apply the Waveform activity preset.
    PresetWaveform,
    /// Restore the default panel layout.
    ResetLayout,
    /// Run the opened schematic.
    Simulate,
    /// Show the keyboard shortcut sheet.
    ShowHelp,
}

impl MenuAction {
    /// Every command, in palette order.
    const ALL: [MenuAction; 22] = [
        MenuAction::OpenProject,
        MenuAction::Undo,
        MenuAction::Redo,
        MenuAction::Delete,
        MenuAction::ZoomIn,
        MenuAction::ZoomOut,
        MenuAction::ZoomFit,
        MenuAction::CycleSidebar,
        MenuAction::SelectMode,
        MenuAction::MoveMode,
        MenuAction::WireMode,
        MenuAction::MeasureMode,
        MenuAction::ProbeMode,
        MenuAction::DrawMode,
        MenuAction::PlaceMode,
        MenuAction::PresetHierarchy,
        MenuAction::PresetDesign,
        MenuAction::PresetVerification,
        MenuAction::PresetWaveform,
        MenuAction::ResetLayout,
        MenuAction::Simulate,
        MenuAction::ShowHelp,
    ];

    /// Visible command text.
    fn label(self) -> &'static str {
        match self {
            MenuAction::OpenProject => "Open project\u{2026}",
            MenuAction::Undo => "Undo",
            MenuAction::Redo => "Redo",
            MenuAction::Delete => "Delete selection",
            MenuAction::ZoomIn => "Zoom in",
            MenuAction::ZoomOut => "Zoom out",
            MenuAction::ZoomFit => "Fit to view",
            MenuAction::CycleSidebar => "Next sidebar tab",
            MenuAction::SelectMode => "Select mode",
            MenuAction::MoveMode => "Move mode",
            MenuAction::WireMode => "Wire mode",
            MenuAction::MeasureMode => "Measure mode",
            MenuAction::ProbeMode => "Probe mode",
            MenuAction::DrawMode => "Draw mode",
            MenuAction::PlaceMode => "Place mode",
            MenuAction::PresetHierarchy => "Hierarchy activity",
            MenuAction::PresetDesign => "Design activity",
            MenuAction::PresetVerification => "Verification activity",
            MenuAction::PresetWaveform => "Waveform activity",
            MenuAction::ResetLayout => "Reset panel layout",
            MenuAction::Simulate => "Run operating point",
            MenuAction::ShowHelp => "Keyboard shortcuts",
        }
    }

    /// Shortcut hint shown beside the command, using this platform's
    /// command-key label.
    fn shortcut(self) -> String {
        match self {
            MenuAction::OpenProject => String::new(),
            MenuAction::Undo => command_shortcut("Z"),
            MenuAction::Redo => shift_command_shortcut("Z"),
            MenuAction::Delete => delete_shortcut().to_string(),
            MenuAction::ZoomIn => "+".to_string(),
            MenuAction::ZoomOut => "-".to_string(),
            MenuAction::ZoomFit => "0".to_string(),
            MenuAction::CycleSidebar => String::new(),
            MenuAction::SelectMode => "Esc".to_string(),
            MenuAction::MoveMode => String::new(),
            MenuAction::WireMode => String::new(),
            MenuAction::MeasureMode => String::new(),
            MenuAction::ProbeMode => "n".to_string(),
            MenuAction::DrawMode => String::new(),
            MenuAction::PlaceMode => String::new(),
            MenuAction::PresetHierarchy
            | MenuAction::PresetDesign
            | MenuAction::PresetVerification
            | MenuAction::PresetWaveform
            | MenuAction::ResetLayout => String::new(),
            MenuAction::Simulate => command_shortcut("\u{21A9}"),
            MenuAction::ShowHelp => "?".to_string(),
        }
    }

    /// Palette group this command belongs to.
    fn group(self) -> &'static str {
        match self {
            MenuAction::OpenProject => "File",
            MenuAction::Undo | MenuAction::Redo | MenuAction::Delete => "Edit",
            MenuAction::ZoomIn
            | MenuAction::ZoomOut
            | MenuAction::ZoomFit
            | MenuAction::CycleSidebar => "View",
            MenuAction::SelectMode
            | MenuAction::MoveMode
            | MenuAction::WireMode
            | MenuAction::MeasureMode
            | MenuAction::ProbeMode
            | MenuAction::DrawMode
            | MenuAction::PlaceMode => "Modes",
            MenuAction::PresetHierarchy
            | MenuAction::PresetDesign
            | MenuAction::PresetVerification
            | MenuAction::PresetWaveform
            | MenuAction::ResetLayout => "Workspace",
            MenuAction::Simulate => "Simulate",
            MenuAction::ShowHelp => "Help",
        }
    }

    /// Extra words the fuzzy filter searches besides the label.
    fn keywords(self) -> &'static str {
        match self {
            MenuAction::OpenProject => "file project directory load",
            MenuAction::Undo => "history back revert",
            MenuAction::Redo => "history forward repeat",
            MenuAction::Delete => "remove erase selection",
            MenuAction::ZoomIn => "view scale magnify bigger",
            MenuAction::ZoomOut => "view scale shrink smaller",
            MenuAction::ZoomFit => "view zoom scale reset bounds window fit",
            MenuAction::CycleSidebar => "panel browser hierarchy signals markers",
            MenuAction::SelectMode => "mode tool pointer band marquee multi",
            MenuAction::MoveMode => "mode tool nudge translate shape",
            MenuAction::WireMode => "mode tool connect pin net route",
            MenuAction::MeasureMode => "mode tool ruler distance point",
            MenuAction::ProbeMode => "mode tool net highlight group probe attach",
            MenuAction::DrawMode => "mode tool draw rectangle path polygon via layout create",
            MenuAction::PlaceMode => {
                "mode tool place pcell insert nmos pmos resistor capacitor layout"
            }
            MenuAction::PresetHierarchy => "workspace layout panel dock preset browser",
            MenuAction::PresetDesign => "workspace layout panel dock preset canvas",
            MenuAction::PresetVerification => "workspace layout panel dock preset markers check",
            MenuAction::PresetWaveform => "workspace layout panel dock preset signals plot",
            MenuAction::ResetLayout => "workspace layout panel dock default restore",
            MenuAction::Simulate => "run spice operating point analysis",
            MenuAction::ShowHelp => "keys bindings cheat sheet overlay",
        }
    }

    /// Stable element id of the menu row.
    fn id(self) -> &'static str {
        match self {
            MenuAction::OpenProject => "menu-item-open-project",
            MenuAction::Undo => "menu-item-undo",
            MenuAction::Redo => "menu-item-redo",
            MenuAction::Delete => "menu-item-delete",
            MenuAction::ZoomIn => "menu-item-zoom-in",
            MenuAction::ZoomOut => "menu-item-zoom-out",
            MenuAction::ZoomFit => "menu-item-zoom-fit",
            MenuAction::CycleSidebar => "menu-item-cycle-sidebar",
            MenuAction::SelectMode => "menu-item-mode-select",
            MenuAction::MoveMode => "menu-item-mode-move",
            MenuAction::WireMode => "menu-item-mode-wire",
            MenuAction::MeasureMode => "menu-item-mode-measure",
            MenuAction::ProbeMode => "menu-item-mode-probe",
            MenuAction::DrawMode => "menu-item-mode-draw",
            MenuAction::PlaceMode => "menu-item-mode-place",
            MenuAction::PresetHierarchy => "menu-item-preset-hierarchy",
            MenuAction::PresetDesign => "menu-item-preset-design",
            MenuAction::PresetVerification => "menu-item-preset-verification",
            MenuAction::PresetWaveform => "menu-item-preset-waveform",
            MenuAction::ResetLayout => "menu-item-reset-layout",
            MenuAction::Simulate => "menu-item-simulate",
            MenuAction::ShowHelp => "menu-item-help",
        }
    }

    /// Short stable name used by palette element ids.
    fn slug(self) -> &'static str {
        match self {
            MenuAction::OpenProject => "open",
            MenuAction::Undo => "undo",
            MenuAction::Redo => "redo",
            MenuAction::Delete => "delete",
            MenuAction::ZoomIn => "zoom-in",
            MenuAction::ZoomOut => "zoom-out",
            MenuAction::ZoomFit => "zoom-fit",
            MenuAction::CycleSidebar => "cycle-sidebar",
            MenuAction::SelectMode => "mode-select",
            MenuAction::MoveMode => "mode-move",
            MenuAction::WireMode => "mode-wire",
            MenuAction::MeasureMode => "mode-measure",
            MenuAction::ProbeMode => "mode-probe",
            MenuAction::DrawMode => "mode-draw",
            MenuAction::PlaceMode => "mode-place",
            MenuAction::PresetHierarchy => "preset-hierarchy",
            MenuAction::PresetDesign => "preset-design",
            MenuAction::PresetVerification => "preset-verification",
            MenuAction::PresetWaveform => "preset-waveform",
            MenuAction::ResetLayout => "reset-layout",
            MenuAction::Simulate => "simulate",
            MenuAction::ShowHelp => "help",
        }
    }
}

/// Shortcut text for the command key, e.g. `⌘K` on macOS and `Ctrl+K` on
/// Linux and Windows.
fn platform_shortcut(key: &str, shift: bool, macos: bool) -> String {
    match (macos, shift) {
        (true, false) => format!("\u{2318}{key}"),
        (true, true) => format!("\u{21E7}\u{2318}{key}"),
        (false, false) => format!("Ctrl+{key}"),
        (false, true) => format!("Ctrl+Shift+{key}"),
    }
}

/// Command-key shortcut on this platform.
fn command_shortcut(key: &str) -> String {
    platform_shortcut(key, false, cfg!(target_os = "macos"))
}

/// Shift+command shortcut on this platform.
fn shift_command_shortcut(key: &str) -> String {
    platform_shortcut(key, true, cfg!(target_os = "macos"))
}

/// Label of the delete key on this platform.
fn delete_shortcut() -> &'static str {
    if cfg!(target_os = "macos") {
        "\u{232B}"
    } else {
        "Del"
    }
}

/// Active tool of a canvas.
///
/// Modes are visible (toolbar chip and status bar), escapable (Esc always
/// unwinds to [`CanvasMode::Select`]), and gate pointer semantics: bands and
/// shift-add only select, wiring only connects pins, and measuring reads a
/// ruler between two clicked points.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CanvasMode {
    /// Pointer selection: click replaces, shift-click adds, drag bands.
    Select,
    /// Placement: arrows nudge the selected object where it has geometry.
    Move,
    /// Connectivity: click a pin, then another pin. Two empty terminals
    /// gain a graphical wire; otherwise their nets merge.
    Wire,
    /// Ruler: two clicks read out the distance between them.
    Measure,
    /// Net probe: clicking a net highlights all its attached geometry.
    Probe,
    /// Layout drawing: the chosen sub-tool creates shapes on the canvas.
    Draw,
    /// PCell placement: selecting a PCell in the palette arms this mode and
    /// the next layout-canvas click places it at the snapped origin.
    Place,
}

impl CanvasMode {
    /// Modes in toolbar order.
    const ALL: [CanvasMode; 7] = [
        CanvasMode::Select,
        CanvasMode::Move,
        CanvasMode::Wire,
        CanvasMode::Measure,
        CanvasMode::Probe,
        CanvasMode::Draw,
        CanvasMode::Place,
    ];

    /// Visible mode name.
    fn label(self) -> &'static str {
        match self {
            CanvasMode::Select => "Select",
            CanvasMode::Move => "Move",
            CanvasMode::Wire => "Wire",
            CanvasMode::Measure => "Measure",
            CanvasMode::Probe => "Probe",
            CanvasMode::Draw => "Draw",
            CanvasMode::Place => "Place",
        }
    }

    /// Stable element id of the toolbar mode chip.
    fn id(self) -> &'static str {
        match self {
            CanvasMode::Select => "mode-select",
            CanvasMode::Move => "mode-move",
            CanvasMode::Wire => "mode-wire",
            CanvasMode::Measure => "mode-measure",
            CanvasMode::Probe => "mode-probe",
            CanvasMode::Draw => "mode-draw",
            CanvasMode::Place => "mode-place",
        }
    }

    /// Command that enters this mode.
    fn action(self) -> MenuAction {
        match self {
            CanvasMode::Select => MenuAction::SelectMode,
            CanvasMode::Move => MenuAction::MoveMode,
            CanvasMode::Wire => MenuAction::WireMode,
            CanvasMode::Measure => MenuAction::MeasureMode,
            CanvasMode::Probe => MenuAction::ProbeMode,
            CanvasMode::Draw => MenuAction::DrawMode,
            CanvasMode::Place => MenuAction::PlaceMode,
        }
    }

    /// Status-bar description of what the next click does.
    fn hint(self) -> &'static str {
        match self {
            CanvasMode::Select => "click selects, drag bands, double-click labels",
            CanvasMode::Move => "drag the instance, or arrows nudge it",
            CanvasMode::Wire => "click or drag from a pin to a second pin",
            CanvasMode::Measure => "click two points to measure",
            CanvasMode::Probe => "click a net to highlight it; 0-7 picks the group",
            CanvasMode::Draw => {
                "drag a rectangle; click path/polygon points, Enter finishes; click places a via"
            }
            CanvasMode::Place => "select a PCell, then click the layout canvas to place it",
        }
    }
}

/// Sub-tool of [`CanvasMode::Draw`] on the layout canvas.
///
/// Escape unwinds one level at a time: an in-progress gesture (a rectangle
/// drag, or path/polygon points) is cancelled first, then Draw falls back
/// to Select — the same discipline as every other mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawTool {
    /// Press-drag-release draws one snapped rectangle.
    Rectangle,
    /// Clicks append path vertices; Enter or a double-click finishes.
    Path,
    /// Clicks append polygon vertices; Enter or a double-click closes.
    Polygon,
    /// Each click places one square via rectangle.
    Via,
}

impl DrawTool {
    /// Sub-tools in toolbar order.
    const ALL: [DrawTool; 4] = [
        DrawTool::Rectangle,
        DrawTool::Path,
        DrawTool::Polygon,
        DrawTool::Via,
    ];

    /// Visible sub-tool name.
    fn label(self) -> &'static str {
        match self {
            DrawTool::Rectangle => "Rectangle",
            DrawTool::Path => "Path",
            DrawTool::Polygon => "Polygon",
            DrawTool::Via => "Via",
        }
    }

    /// Stable element id of the toolbar sub-tool chip.
    fn id(self) -> &'static str {
        match self {
            DrawTool::Rectangle => "draw-tool-rectangle",
            DrawTool::Path => "draw-tool-path",
            DrawTool::Polygon => "draw-tool-polygon",
            DrawTool::Via => "draw-tool-via",
        }
    }

    /// Whether this sub-tool collects clicked points until finished.
    fn collects_points(self) -> bool {
        matches!(self, DrawTool::Path | DrawTool::Polygon)
    }
}

/// One built-in device PCell offered by the layout PCell palette.
///
/// The names are exactly the [`PcellRegistry`] built-ins over the structural
/// device package ([`builtin_pcell_registry`]); placement looks the cell up
/// in that registry by [`Self::name`] and evaluates it through
/// [`PcellCache::evaluate`]. [`Self::parameters`] lists the parameter names
/// each cell accepts: lengths (`w`, `l`) are passed through as strings such
/// as `2u`, counts (`fingers`, `segments`) as decimal strings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PcellChoice {
    /// `nmos` MOSFET PCell.
    Nmos,
    /// `pmos` MOSFET PCell.
    Pmos,
    /// `resistor` PCell.
    Resistor,
    /// `capacitor` PCell.
    Capacitor,
}

impl PcellChoice {
    /// Palette entries in display order (the registry order).
    const ALL: [PcellChoice; 4] = [
        PcellChoice::Nmos,
        PcellChoice::Pmos,
        PcellChoice::Resistor,
        PcellChoice::Capacitor,
    ];

    /// Registry / PCell ABI name.
    fn name(self) -> &'static str {
        match self {
            PcellChoice::Nmos => "nmos",
            PcellChoice::Pmos => "pmos",
            PcellChoice::Resistor => "resistor",
            PcellChoice::Capacitor => "capacitor",
        }
    }

    /// The choice registered under `name`, if it is a built-in.
    fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.name() == name)
    }

    /// Stable element id of the palette button.
    fn id(self) -> &'static str {
        match self {
            PcellChoice::Nmos => "pcell-nmos",
            PcellChoice::Pmos => "pcell-pmos",
            PcellChoice::Resistor => "pcell-resistor",
            PcellChoice::Capacitor => "pcell-capacitor",
        }
    }

    /// Parameter names this cell accepts, in form order.
    fn parameters(self) -> &'static [&'static str] {
        match self {
            PcellChoice::Nmos | PcellChoice::Pmos => &["w", "l", "fingers"],
            PcellChoice::Resistor => &["w", "l", "segments"],
            PcellChoice::Capacitor => &["w", "l"],
        }
    }

    /// Value used when the corresponding form field is left empty.
    fn default_value(self, parameter: &str) -> &'static str {
        match (self, parameter) {
            (PcellChoice::Resistor, "w") => "1u",
            (PcellChoice::Resistor, "l") => "10u",
            (PcellChoice::Resistor, "segments") => "1",
            (_, "w") => "2u",
            (_, "l") => "0.15u",
            (_, "fingers") => "1",
            _ => "",
        }
    }

    /// Instance-name prefix for a placed cell of this kind.
    fn instance_prefix(self) -> &'static str {
        match self {
            PcellChoice::Nmos | PcellChoice::Pmos => "M",
            PcellChoice::Resistor => "R",
            PcellChoice::Capacitor => "C",
        }
    }
}

/// The built-in PCell registry over the clean-room structural device package.
///
/// This is the same package the device PCells resolve their layers and
/// database unit from in `icstudio-models`; the UI adds no layer numbers of
/// its own.
fn builtin_pcell_registry() -> Result<PcellRegistry, String> {
    PcellRegistry::from_device_package(&DevicePackage::sky130_style())
        .map_err(|error| error.to_string())
}

/// Builds the ABI parameter map for `choice` from the PCell form fields:
/// typed text is trimmed and passed through, an empty field uses the cell's
/// default, and parameters the cell does not accept are never sent.
fn pcell_parameter_map(
    form: Option<&LayoutForm>,
    choice: PcellChoice,
    cx: &gpui_kit::App,
) -> BTreeMap<String, String> {
    let text = |field: Option<&Entity<InputState>>| -> String {
        field
            .map(|state| state.read(cx).value().trim().to_string())
            .unwrap_or_default()
    };
    let (w, l, fingers, segments) = match form {
        Some(form) => (
            text(Some(&form.pcell_w)),
            text(Some(&form.pcell_l)),
            text(Some(&form.pcell_fingers)),
            text(Some(&form.pcell_segments)),
        ),
        None => (String::new(), String::new(), String::new(), String::new()),
    };
    let mut parameters = BTreeMap::new();
    for parameter in choice.parameters() {
        let typed = match *parameter {
            "w" => &w,
            "l" => &l,
            "fingers" => &fingers,
            "segments" => &segments,
            _ => &w,
        };
        let value = if typed.is_empty() {
            choice.default_value(parameter).to_string()
        } else {
            typed.clone()
        };
        parameters.insert(parameter.to_string(), value);
    }
    parameters
}

/// First unused instance name for `choice` in the layout's top cell
/// (`M1`, `R1`, \u{2026}), so a placed instance never needs a rename.
fn next_pcell_instance_name(layout: &Layout, choice: PcellChoice) -> String {
    let prefix = choice.instance_prefix();
    let Some(top) = layout.cells.get(&layout.top) else {
        return format!("{prefix}1");
    };
    let mut number = 1_u32;
    loop {
        let candidate = format!("{prefix}{number}");
        if !top
            .instances
            .iter()
            .any(|instance| instance.name == candidate)
        {
            return candidate;
        }
        number += 1;
    }
}

/// An in-progress rectangle draw drag, in snapped database units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DrawRectDrag {
    /// Snapped press point.
    start: (i64, i64),
    /// Latest snapped pointer point.
    current: (i64, i64),
}

impl DrawRectDrag {
    /// Normalised rectangle: `(min_x, min_y, max_x, max_y)`.
    fn bounds(&self) -> (i64, i64, i64, i64) {
        (
            self.start.0.min(self.current.0),
            self.start.1.min(self.current.1),
            self.start.0.max(self.current.0),
            self.start.1.max(self.current.1),
        )
    }
}

/// Live editing session over one durable schematic.
///
/// The store is authoritative: `revision` is the revision last read or saved,
/// and every edit is committed with it as the expected revision before the
/// in-memory schematic and scene change.
struct SchematicSession {
    root: PathBuf,
    name: String,
    revision: u64,
    schematic: Schematic,
    form: Option<SchematicForm>,
}

/// A net merge held back because it would short supplies, tie a signal to a
/// supply, or join two driven nets.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingMerge {
    /// Pin whose net survives.
    from: (String, usize),
    /// Pin whose net is renamed.
    to: (String, usize),
    /// Human-readable reason the merge needs confirmation.
    warning: String,
}

/// One computed net merge: the atomic patch and what it touches.
struct MergePlan {
    /// Atomic remove/add operations, one pair per affected instance.
    operations: Vec<PatchOp>,
    /// Safety warning that turns the merge into a confirmation.
    warning: Option<String>,
}

/// Text fields backing the editing forms.
///
/// They are created on the first render (an [`InputState`] needs a window) and
/// kept for the life of the session, so values survive re-renders.
struct SchematicForm {
    add_name: Entity<InputState>,
    add_master: Entity<InputState>,
    add_terminals: Entity<InputState>,
    add_model: Entity<InputState>,
    parameter_key: Entity<InputState>,
    parameter_value: Entity<InputState>,
}

/// The top-level workbench view.
pub struct Workbench {
    snapshot: Option<ProjectSnapshot>,
    project_root: Option<PathBuf>,
    selection: Option<Selection>,
    schematic: Option<SchematicCanvas>,
    layout: Option<LayoutCanvas>,
    /// Open symbol editor; independent of the schematic it can bind against.
    symbol: Option<SymbolCanvas>,
    waveform: Option<WaveformView>,
    /// Cursor being dragged on the waveform plot.
    waveform_drag: Option<CursorId>,
    /// Exact-X entry for the active cursor, created on first render.
    waveform_x_input: Option<Entity<InputState>>,
    /// Level fraction entry for the delay/threshold templates, created on first render.
    waveform_level_input: Option<Entity<InputState>>,
    /// Last cursor or measurement input error.
    waveform_error: Option<String>,
    /// Typed VCD path in the Signals panel, created on first render.
    vcd_path_input: Option<Entity<InputState>>,
    /// Typed VCD path in the centre waveform panel, created on first render.
    waveform_vcd_path_input: Option<Entity<InputState>>,
    /// Typed VCD export path in the Signals panel, created on first render.
    vcd_export_path_input: Option<Entity<InputState>>,
    /// Typed VCD export path in the centre waveform panel, created on first render.
    waveform_vcd_export_path_input: Option<Entity<InputState>>,
    /// Typed export threshold in the Signals panel (blank: per-signal midpoint).
    vcd_export_threshold_input: Option<Entity<InputState>>,
    /// Typed export threshold in the centre waveform panel.
    waveform_vcd_export_threshold_input: Option<Entity<InputState>>,
    /// Typed CSV export path in the centre waveform panel, created on first render.
    waveform_csv_export_path_input: Option<Entity<InputState>>,
    /// Typed PNG export path in the centre waveform panel, created on first render.
    waveform_png_export_path_input: Option<Entity<InputState>>,
    /// Confirmation of the last successful CSV export (path + signal count).
    waveform_csv_export_confirmation: Option<String>,
    /// Last CSV export error, rendered as `error: <message>` in the controls.
    waveform_csv_export_error: Option<String>,
    /// Confirmation of the last successful PNG export (path + signal count).
    waveform_png_export_confirmation: Option<String>,
    /// Last PNG export error, rendered as `error: <message>` in the controls.
    waveform_png_export_error: Option<String>,
    /// Confirmation of the last successful VCD export (path + signal count).
    waveform_export_confirmation: Option<String>,
    /// Last VCD export error, rendered as `error: <message>` in the controls.
    waveform_export_error: Option<String>,
    /// Unified ERC/DRC/LVS marker database.
    markers: MarkerDb,
    /// Selected marker, shared by the list, canvas, and info pane.
    marker_selected: Option<MarkerId>,
    /// Marker list filtering.
    marker_filter: MarkerFilter,
    /// Waiver reason input, created on first render.
    marker_waiver_reason: Option<Entity<InputState>>,
    /// Layout name of the last imported DRC report, guarding canvas overlays.
    marker_layout: Option<String>,
    /// Parsed reviewer artifact, when one is loaded.
    review: Option<ReviewArtifact>,
    /// Baseline, dispositions, filter, and selection of the review.
    review_state: ReviewState,
    /// Last review load or action error.
    review_error: Option<String>,
    /// Path filter input, created on first render.
    review_path: Option<Entity<InputState>>,
    /// Multi-edit field inputs, keyed by field key.
    multi_inputs: BTreeMap<String, Entity<InputState>>,
    /// Selection signature the multi-edit inputs belong to.
    multi_signature: String,
    /// Last multi-edit failure.
    multi_error: Option<String>,
    /// Last schematic or layout edit failure, shown in the inspector.
    last_error: Option<String>,
    /// Last cross-probe derived from a canvas selection.
    cross_probe: Option<CrossProbe>,
    /// Docked panel layout of this session.
    workspace: Workspace,
    /// Named user workspaces.
    saved_workspaces: BTreeMap<String, Workspace>,
    /// Last workspace persistence or restore error.
    workspace_error: Option<String>,
    /// Workspace name input, created on first render.
    workspace_name: Option<Entity<InputState>>,
    /// Explicitly loaded display resources, when a display file was opened
    /// successfully. `None` means the token colour cycle plus synthesized
    /// layer names (see `crate::draw_list::synthesized_display_resources`).
    display_resources: Option<DisplayResources>,
    /// Path of the display file above, remembered in the workspace session
    /// state so reopening the workbench restores it. Kept even when the
    /// file is currently missing or corrupt, so fixing the file and
    /// reopening recovers the palette.
    display_path: Option<PathBuf>,
    /// Last display-resources load or restore error, rendered as
    /// `error: <message>` in the LSW and mirrored into `last_error`.
    display_error: Option<String>,
    /// Zoom/pan of the schematic canvas.
    viewport: CanvasViewport,
    /// Last canvas position in canvas-local pixels; the palette places there.
    last_canvas_position: Option<(f32, f32)>,
    /// First pin of a pending wire connection: (instance, pin index).
    pending_pin: Option<(String, usize)>,
    /// Net merge waiting for confirmation of a safety warning.
    pending_merge: Option<PendingMerge>,
    /// Move-mode instance drag in progress, if any.
    drag_move: Option<DragMove>,
    /// Wire-mode press-drag-release gesture in progress, if any.
    wire_drag: Option<WireDrag>,
    /// Pin whose synthesised click event must be ignored because a
    /// press-drag-release wire gesture already consumed it.
    suppress_next_pin_click: Option<(String, usize)>,
    /// Inline label editor opened on empty canvas, if any.
    label_edit: Option<LabelEdit>,
    /// Text field backing the inline label editor, created on first render.
    label_input: Option<Entity<InputState>>,
    /// Whether the keyboard-shortcut overlay is open.
    help_open: bool,
    /// Open top-level menu, if any.
    open_menu: Option<Menu>,
    /// Rubber-band selection in progress.
    marquee: Option<Marquee>,
    /// In-memory undo/redo snapshots of the editable schematic.
    schematic_undo: Vec<Schematic>,
    schematic_redo: Vec<Schematic>,
    /// Focus handle of the workbench shell, for keyboard shortcuts.
    focus: Option<FocusHandle>,
    /// Last laid-out canvas size in pixels, updated every render.
    canvas_size: (f32, f32),
    /// Whether the next render should fit the schematic to its bounds.
    needs_fit: bool,
    /// Canvas that owns the mode shown in the toolbar and status bar.
    active_canvas: ActiveCanvas,
    /// Mode shown when no canvas is open.
    default_mode: CanvasMode,
    /// First ruler endpoint.
    measure_start: Option<MeasurePoint>,
    /// Second ruler endpoint.
    measure_end: Option<MeasurePoint>,
    /// Whether the command palette is open.
    palette_open: bool,
    /// Fuzzy query typed into the command palette.
    palette_query: String,
    /// Index of the highlighted palette entry.
    palette_selected: usize,
    /// How canvas clicks resolve through the layout hierarchy.
    hierarchy_mode: HierarchyMode,
    /// Net-highlight groups and the active group.
    highlights: HighlightGroups,
    /// Net most recently probed; the target of a group assignment and the
    /// only net whose XL flight lines paint on the layout canvas. Flight
    /// lines follow this probe (chosen over a separate toggle): they show
    /// while the probed net is still held by a highlight group, and hide
    /// when that holding is cleared (group "Clear", the number-key toggle,
    /// or "Clear all", which also resets this to `None`).
    probed_net: Option<String>,
    /// Design files stored under the project root, refreshed when it changes.
    stored: StoredDesigns,
    /// Links from hierarchy views to stored designs, loaded when the
    /// project root is opened; a missing file means no links.
    view_links: ViewLinks,
    /// Last view-link load, link, or unlink failure, shown in the
    /// Hierarchy panel. A corrupt links file leaves `view_links` empty
    /// and records its error here without breaking the panel.
    view_link_error: Option<String>,
    /// Last DRC run id loaded into the marker database.
    last_drc_run: Option<String>,
    /// Project-root entry of the Hierarchy panel, created on first render.
    project_path: Option<Entity<InputState>>,
}

/// Which canvas produced the current cross-probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeSource {
    Schematic,
    Layout,
}

/// One cross-probe: the labels of the selected object and everything they
/// matched in the other view.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CrossProbe {
    source: ProbeSource,
    /// Names carried by the selection (instance name, terminal nets, or the
    /// hierarchy labels of a layout shape).
    labels: BTreeSet<String>,
    /// Matching layout shape keys.
    shapes: BTreeSet<ShapeKey>,
    /// Matching schematic instance names.
    instances: BTreeSet<String>,
}

impl CrossProbe {
    /// Inspector text: the matched labels and objects in both views.
    fn describe(&self) -> String {
        let labels = self.labels.iter().cloned().collect::<Vec<_>>().join(", ");
        let instances = if self.instances.is_empty() {
            "none".to_string()
        } else {
            self.instances
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        };
        format!(
            "cross-probe [{}] \u{2192} {} layout shape(s), schematic: {instances}",
            labels,
            self.shapes.len()
        )
    }
}

/// Layout canvas state: the flattened scene plus the selected shape.
struct LayoutCanvas {
    scene: LayoutScene,
    /// Tool mode owned by this canvas.
    mode: CanvasMode,
    /// Kept across edits so the canvas does not jump after every save.
    viewport: Viewport,
    /// The fitted viewport at zoom 100%, kept so zoom/pan can be reapplied.
    fit: Viewport,
    /// Current zoom relative to the fitted view.
    zoom: f32,
    selected: Option<LayoutSelection>,
    /// Additional objects selected with shift-click (ordered, deduplicated).
    secondary: Vec<LayoutSelection>,
    /// Last click point in canvas pixels, for overlap cycling.
    last_click: Option<(f32, f32)>,
    /// Whether the store has an earlier state to undo.
    can_undo: bool,
    /// Whether the store has a later state to redo.
    can_redo: bool,
    /// Layers hidden by the layer palette.
    hidden_layers: BTreeSet<(u16, u16)>,
    /// Layer picked in the palette for new geometry.
    active_layer: Option<(u16, u16)>,
    /// Active Draw sub-tool; remembered while Draw mode is left and
    /// re-entered.
    draw_tool: DrawTool,
    /// Rectangle press-drag-release in progress, if any (snapped dbu).
    draw_drag: Option<DrawRectDrag>,
    /// Path/polygon vertices clicked so far, in snapped dbu.
    draw_points: Vec<(i64, i64)>,
    /// Latest snapped pointer point, for the live point-tool preview.
    draw_cursor: Option<(i64, i64)>,
    /// PCell armed for placement by the palette, when any. Arming enters
    /// [`CanvasMode::Place`]; a canvas click then places the cell and stays
    /// armed (a repeat placement of the same cell fails with the named
    /// cell-name collision instead of renaming silently).
    pcell: Option<PcellChoice>,
    /// Latest snapped pointer point while a PCell is armed, for the ghost
    /// preview of its generated bounds.
    pcell_cursor: Option<(i64, i64)>,
    /// Editable store binding; `None` for a read-only layout.
    session: Option<LayoutSession>,
}

impl LayoutCanvas {
    /// Applies a click: replace, or toggle into the secondary set.
    fn select_layout(&mut self, selection: LayoutSelection, add: bool) {
        if add {
            if self.selected.as_ref() == Some(&selection) {
                return;
            }
            if let Some(index) = self
                .secondary
                .iter()
                .position(|candidate| *candidate == selection)
            {
                self.secondary.remove(index);
            } else {
                self.secondary.push(selection);
            }
        } else {
            self.selected = Some(selection);
            self.secondary.clear();
        }
    }

    /// Primary first, then the secondary selections.
    fn selected_entries(&self) -> Vec<&LayoutSelection> {
        self.selected.iter().chain(self.secondary.iter()).collect()
    }
}

/// Live editing session over one durable layout.
///
/// The store is authoritative: `revision` is the revision last read or saved,
/// and every edit is committed with it as the expected revision before the
/// in-memory layout and scene change.
struct LayoutSession {
    root: PathBuf,
    name: String,
    revision: u64,
    layout: Layout,
    form: Option<LayoutForm>,
    /// Content-addressed cache generated PCells are evaluated through, so a
    /// repeated placement with the same parameters never re-runs the cell.
    pcell_cache: PcellCache,
}

/// Text fields backing the layout editing forms.
struct LayoutForm {
    layer: Entity<InputState>,
    datatype: Entity<InputState>,
    x: Entity<InputState>,
    y: Entity<InputState>,
    width: Entity<InputState>,
    height: Entity<InputState>,
    dx: Entity<InputState>,
    dy: Entity<InputState>,
    /// Path-tool width in dbu; empty falls back to the documented default.
    path_width: Entity<InputState>,
    /// PCell `w` parameter text (for example `2u`), passed to the PCell ABI.
    pcell_w: Entity<InputState>,
    /// PCell `l` parameter text, passed to the PCell ABI.
    pcell_l: Entity<InputState>,
    /// PCell `fingers` parameter text (MOSFET cells only).
    pcell_fingers: Entity<InputState>,
    /// PCell `segments` parameter text (resistor cell only).
    pcell_segments: Entity<InputState>,
}

/// Symbol canvas state: the laid-out scene, selection, and editing session.
struct SymbolCanvas {
    scene: SymbolScene,
    /// Primary selected pin or shape, by index into the symbol.
    selected: Option<SymbolElement>,
    /// Additional elements selected with shift-click (ordered, deduplicated).
    secondary: Vec<SymbolElement>,
    /// Editable store binding; `None` for a read-only symbol.
    session: Option<SymbolSession>,
    /// Last binding attempt: the ordered pin-to-terminal mapping or the
    /// mismatch message.
    binding: Option<Result<PinBinding, String>>,
}

impl SymbolCanvas {
    /// Whether an element is selected (primary or secondary).
    fn is_selected(&self, element: SymbolElement) -> bool {
        self.selected == Some(element) || self.secondary.contains(&element)
    }

    /// Applies a click: replace, or toggle into the secondary set.
    fn select(&mut self, element: SymbolElement, add: bool) {
        if add {
            if self.selected == Some(element) {
                return;
            }
            if let Some(index) = self
                .secondary
                .iter()
                .position(|candidate| *candidate == element)
            {
                self.secondary.remove(index);
            } else {
                self.secondary.push(element);
            }
        } else {
            self.selected = Some(element);
            self.secondary.clear();
        }
    }

    /// Primary first, then the secondary selections.
    fn selected_elements(&self) -> Vec<SymbolElement> {
        self.selected
            .into_iter()
            .chain(self.secondary.iter().copied())
            .collect()
    }
}

/// Live editing session over one durable symbol.
///
/// The store is authoritative: `revision` is the revision last read or saved,
/// and every edit is committed with it as the expected revision before the
/// in-memory symbol and scene change.
struct SymbolSession {
    root: PathBuf,
    name: String,
    revision: u64,
    symbol: Symbol,
    form: Option<SymbolForm>,
}

/// Text fields backing the symbol editing forms.
struct SymbolForm {
    pin_name: Entity<InputState>,
    pin_direction: Entity<InputState>,
    pin_x: Entity<InputState>,
    pin_y: Entity<InputState>,
    move_dx: Entity<InputState>,
    move_dy: Entity<InputState>,
    rect_x1: Entity<InputState>,
    rect_y1: Entity<InputState>,
    rect_x2: Entity<InputState>,
    rect_y2: Entity<InputState>,
}

/// Error reading a persisted DRC report into the workbench.
#[derive(Debug)]
pub enum DrcReportError {
    /// No project root is bound to the workbench.
    NoProjectRoot,
    /// The run id is not one safe path component.
    InvalidRunId(String),
    /// The report file could not be read.
    Io(std::io::Error),
    /// The report file is not a valid DRC report.
    Report(icstudio_drc::DrcError),
}

impl std::fmt::Display for DrcReportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DrcReportError::NoProjectRoot => f.write_str("no project root is open"),
            DrcReportError::InvalidRunId(message) => f.write_str(message),
            DrcReportError::Io(error) => write!(f, "DRC report file error: {error}"),
            DrcReportError::Report(error) => write!(f, "invalid DRC report: {}", error.0),
        }
    }
}

impl std::error::Error for DrcReportError {}

impl From<std::io::Error> for DrcReportError {
    fn from(error: std::io::Error) -> Self {
        DrcReportError::Io(error)
    }
}

impl Workbench {
    /// Build a workbench, optionally bound read-only to an opened project.
    pub fn new(snapshot: Option<ProjectSnapshot>, project_root: Option<PathBuf>) -> Self {
        let mut workbench = Self {
            snapshot,
            project_root,
            selection: None,
            schematic: None,
            layout: None,
            symbol: None,
            waveform: None,
            waveform_drag: None,
            waveform_x_input: None,
            waveform_level_input: None,
            waveform_error: None,
            vcd_path_input: None,
            waveform_vcd_path_input: None,
            vcd_export_path_input: None,
            waveform_vcd_export_path_input: None,
            vcd_export_threshold_input: None,
            waveform_vcd_export_threshold_input: None,
            waveform_csv_export_path_input: None,
            waveform_png_export_path_input: None,
            waveform_csv_export_confirmation: None,
            waveform_csv_export_error: None,
            waveform_png_export_confirmation: None,
            waveform_png_export_error: None,
            waveform_export_confirmation: None,
            waveform_export_error: None,
            markers: MarkerDb::new(),
            marker_selected: None,
            marker_filter: MarkerFilter::default(),
            marker_waiver_reason: None,
            marker_layout: None,
            review: None,
            review_state: ReviewState::new(),
            review_error: None,
            review_path: None,
            multi_inputs: BTreeMap::new(),
            multi_signature: String::new(),
            multi_error: None,
            last_error: None,
            cross_probe: None,
            workspace: Workspace::default_layout(),
            saved_workspaces: BTreeMap::new(),
            workspace_error: None,
            workspace_name: None,
            display_resources: None,
            display_path: None,
            display_error: None,
            viewport: CanvasViewport::default(),
            last_canvas_position: None,
            pending_pin: None,
            pending_merge: None,
            drag_move: None,
            wire_drag: None,
            suppress_next_pin_click: None,
            label_edit: None,
            label_input: None,
            help_open: false,
            open_menu: None,
            marquee: None,
            schematic_undo: Vec::new(),
            schematic_redo: Vec::new(),
            focus: None,
            canvas_size: (metrics.canvas_width, metrics.canvas_height),
            needs_fit: false,
            active_canvas: ActiveCanvas::Schematic,
            default_mode: CanvasMode::Select,
            measure_start: None,
            measure_end: None,
            palette_open: false,
            palette_query: String::new(),
            palette_selected: 0,
            hierarchy_mode: HierarchyMode::Through,
            highlights: HighlightGroups::default(),
            probed_net: None,
            stored: StoredDesigns::default(),
            view_links: ViewLinks::new(),
            view_link_error: None,
            last_drc_run: None,
            project_path: None,
        };
        workbench.refresh_stored();
        workbench.refresh_view_links();
        workbench.restore_display_from_workspace_file();
        workbench
    }

    /// Re-reads the view links of the project root.
    ///
    /// A missing links file loads as no links ([`ViewLinks::load`]); a
    /// corrupt one leaves the links empty and records the error for the
    /// Hierarchy panel instead of failing the open.
    fn refresh_view_links(&mut self) {
        let Some(root) = self.project_root.clone() else {
            self.view_links = ViewLinks::new();
            self.view_link_error = None;
            return;
        };
        match ViewLinks::load(&root) {
            Ok(links) => {
                self.view_links = links;
                self.view_link_error = None;
            }
            Err(error) => {
                self.view_links = ViewLinks::new();
                self.view_link_error = Some(error.to_string());
            }
        }
    }

    /// Name of the stored design of `kind` currently open in its editor.
    fn open_design(&self, kind: LinkKind) -> Option<String> {
        match kind {
            LinkKind::Schematic => self
                .schematic
                .as_ref()?
                .session
                .as_ref()
                .map(|session| session.name.clone()),
            LinkKind::Layout => self
                .layout
                .as_ref()?
                .session
                .as_ref()
                .map(|session| session.name.clone()),
            LinkKind::Symbol => self
                .symbol
                .as_ref()?
                .session
                .as_ref()
                .map(|session| session.name.clone()),
        }
    }

    /// The first open stored design (schematic, then layout, then symbol)
    /// as `(kind, name)`, when any editor has one.
    fn current_design(&self) -> Option<(LinkKind, String)> {
        [LinkKind::Schematic, LinkKind::Layout, LinkKind::Symbol]
            .into_iter()
            .find_map(|kind| self.open_design(kind).map(|name| (kind, name)))
    }

    /// The selected hierarchy view as `(library, cell, view)`, if a view
    /// row (not a library or cell row) is selected.
    fn selected_view(&self) -> Option<(String, String, String)> {
        let selection = self.selection.as_ref()?;
        if selection.kind != SelectionKind::View {
            return None;
        }
        let mut parts = selection.path.split('/');
        let library = parts.next()?.to_string();
        let cell = parts.next()?.to_string();
        let view = parts.next()?.to_string();
        if parts.next().is_some() {
            return None;
        }
        Some((library, cell, view))
    }

    /// Links the currently open design to the selected hierarchy view.
    ///
    /// The design's kind must match the open editor: a view named after a
    /// kind (`schematic`, `layout`, or `symbol`) requires an open design
    /// of that kind, while a view with any other name accepts the first
    /// open design. The link is applied to a clone and persisted through
    /// [`ViewLinks::save`] first; only a successful save replaces the
    /// in-memory links, so a validation or write failure leaves both
    /// memory and disk untouched and records the error for the panel.
    pub fn link_current_design(&mut self) {
        match self.link_current_design_inner() {
            Ok(()) => {
                self.view_link_error = None;
                self.last_error = None;
            }
            Err(message) => {
                self.view_link_error = Some(message.clone());
                self.last_error = Some(message);
            }
        }
    }

    fn link_current_design_inner(&mut self) -> Result<(), String> {
        let root = self
            .project_root
            .clone()
            .ok_or_else(|| "no project root is open".to_string())?;
        let snapshot = self
            .snapshot
            .clone()
            .ok_or_else(|| "no project is open".to_string())?;
        let (library, cell, view) = self.selected_view().ok_or_else(|| {
            "select a view in the Hierarchy panel to link the current design".to_string()
        })?;
        let (kind, name) = match LinkKind::parse(&view) {
            Some(expected) => {
                let name =
                    self.open_design(expected)
                        .ok_or_else(|| match self.current_design() {
                            Some((actual, actual_name)) => format!(
                                "cannot link {actual} design '{actual_name}' to view \
                             '{library}/{cell}/{view}': this view expects a {expected} design"
                            ),
                            None => format!(
                                "no {expected} design is open to link to \
                             '{library}/{cell}/{view}'"
                            ),
                        })?;
                (expected, name)
            }
            None => self
                .current_design()
                .ok_or_else(|| "no schematic, layout, or symbol is open to link".to_string())?,
        };
        let link = ViewLink::new(kind, name).map_err(|error| error.to_string())?;
        let mut candidate = self.view_links.clone();
        candidate
            .link(&snapshot, &library, &cell, &view, link)
            .map_err(|error| error.to_string())?;
        ViewLinks::save(&root, &candidate).map_err(|error| error.to_string())?;
        self.view_links = candidate;
        Ok(())
    }

    /// Removes the link of one hierarchy view, persisting the removal
    /// through [`ViewLinks::save`] before the in-memory links change, so
    /// a failure leaves both memory and disk untouched.
    pub fn unlink_view(&mut self, library: &str, cell: &str, view: &str) {
        let outcome = (|| -> Result<(), String> {
            let root = self
                .project_root
                .clone()
                .ok_or_else(|| "no project root is open".to_string())?;
            let mut candidate = self.view_links.clone();
            candidate
                .unlink(library, cell, view)
                .map_err(|error| error.to_string())?;
            ViewLinks::save(&root, &candidate).map_err(|error| error.to_string())?;
            self.view_links = candidate;
            Ok(())
        })();
        match outcome {
            Ok(()) => {
                self.view_link_error = None;
                self.last_error = None;
            }
            Err(message) => {
                self.view_link_error = Some(message.clone());
                self.last_error = Some(message);
            }
        }
    }

    /// Opens the stored design a view link points at, in the editor for
    /// its kind.
    pub fn open_linked_design(&mut self, kind: LinkKind, name: &str) {
        let stored_kind = match kind {
            LinkKind::Schematic => StoredKind::Schematic,
            LinkKind::Layout => StoredKind::Layout,
            LinkKind::Symbol => StoredKind::Symbol,
        };
        self.open_stored(stored_kind, name);
    }

    /// Re-reads the stored design listing of the project root.
    ///
    /// Listing failures are remembered per workbench, not printed: an empty
    /// store and a missing store both list nothing.
    fn refresh_stored(&mut self) {
        let Some(root) = self.project_root.clone() else {
            self.stored = StoredDesigns::default();
            return;
        };
        let mut stored = StoredDesigns::default();
        match SchematicStore::list(&root) {
            Ok(names) => stored.schematics = names,
            Err(error) => stored.error = Some(error.to_string()),
        }
        match LayoutStore::list(&root) {
            Ok(names) => stored.layouts = names,
            Err(error) => stored.error = Some(error.to_string()),
        }
        match SymbolStore::list(&root) {
            Ok(names) => stored.symbols = names,
            Err(error) => stored.error = Some(error.to_string()),
        }
        match ResultStore::list(&results_directory(&root)) {
            Ok(names) => stored.results = names,
            Err(error) => stored.error = Some(error.to_string()),
        }
        stored.drc_runs = list_runs(&root.join(DRC_DIRECTORY));
        self.stored = stored;
    }

    /// Focus handle of the shell, created on first render (it needs a context).
    fn ensure_focus(&mut self, cx: &mut Context<Self>) -> FocusHandle {
        self.focus.get_or_insert_with(|| cx.focus_handle()).clone()
    }

    /// Gives the shell keyboard focus so shortcut keys reach it.
    fn focus_shell(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = self.focus.as_ref() {
            focus.focus(window, cx);
        }
    }

    /// Whether one of the text fields inside the canvas area currently
    /// holds keyboard focus: the centre waveform panel path/export fields
    /// and the inline schematic label editor.
    ///
    /// The canvas mouse-down handler runs after a press on such a field
    /// has focused it; focusing the shell there would blur the field, so
    /// typed text would never reach it. Presses on canvas elements that
    /// are not text fields (instances, pins, plot) still focus the shell.
    fn canvas_input_focused(&self, window: &Window, cx: &Context<Self>) -> bool {
        [
            &self.waveform_csv_export_path_input,
            &self.waveform_png_export_path_input,
            &self.waveform_vcd_path_input,
            &self.waveform_vcd_export_path_input,
            &self.waveform_vcd_export_threshold_input,
            &self.label_input,
        ]
        .iter()
        .any(|state| {
            state.as_ref().is_some_and(|state| {
                state
                    .read(cx)
                    .presentation()
                    .focus_handle()
                    .is_focused(window)
            })
        })
    }

    /// Attaches a schematic to the centre canvas, laid out deterministically.
    ///
    /// This is the ephemeral (unsaved) path: no store binding is created,
    /// the schematic is retained in memory, and Move-mode nudges persist
    /// through the placement sidecar instead of the IR. IR positions,
    /// wires, and labels still render, with IR positions taking precedence
    /// over any sidecar entry.
    pub fn with_schematic(mut self, schematic: Schematic) -> Self {
        self.drag_move = None;
        self.wire_drag = None;
        self.label_edit = None;
        let scene = SchematicScene::layout(&schematic);
        self.last_error = scene.warnings().first().cloned();
        self.schematic = Some(SchematicCanvas {
            scene,
            mode: CanvasMode::Select,
            selected: SelectionSet::default(),
            session: None,
            ephemeral: Some(schematic),
            simulation: None,
            placements: BTreeMap::new(),
            selected_label: None,
            selected_pins: Vec::new(),
        });
        self.needs_fit = true;
        self
    }

    /// Opens a durable schematic from a project root for editing.
    ///
    /// Reads through [`SchematicStore::open`] and remembers the root, name and
    /// stored revision, so later edits are revision-checked saves.
    pub fn open_schematic(root: &Path, name: &str) -> Result<Self, SchematicError> {
        let schematic = SchematicStore::open(root, name)?;
        let mut workbench = Self::new(None, Some(root.to_path_buf()));
        workbench.install_schematic(root, name, schematic);
        Ok(workbench)
    }

    fn install_schematic(&mut self, root: &Path, name: &str, schematic: Schematic) {
        self.drag_move = None;
        self.wire_drag = None;
        self.label_edit = None;
        // Placement is UI session state; a corrupt sidecar keeps the
        // auto-layout and surfaces the error instead of failing the open.
        // The scene applies IR > sidecar > grid precedence, so sidecar
        // entries for IR-placed instances are shadowed, not removed.
        let (placements, placement_error) = match crate::placement::load(root, name) {
            Ok(placements) => (placements, None),
            Err(error) => (BTreeMap::new(), Some(error)),
        };
        let scene = SchematicScene::layout_with_positions(&schematic, &placements);
        let scene_warning = scene.warnings().first().cloned();
        self.schematic = Some(SchematicCanvas {
            scene,
            mode: CanvasMode::Select,
            selected: SelectionSet::default(),
            session: Some(SchematicSession {
                root: root.to_path_buf(),
                name: name.to_string(),
                revision: schematic.revision(),
                schematic,
                form: None,
            }),
            ephemeral: None,
            simulation: None,
            placements,
            selected_label: None,
            selected_pins: Vec::new(),
        });
        self.needs_fit = true;
        self.last_error = placement_error.or(scene_warning);
    }

    /// Opens a durable layout from a project root for editing.
    ///
    /// Pending journal entries are replayed first ([`LayoutStore::recover`]),
    /// then the layout is read through [`LayoutStore::open`] and the root, name
    /// and stored revision are remembered, so later edits are
    /// revision-checked saves.
    pub fn open_layout(root: &Path, name: &str) -> Result<Self, LayoutStoreError> {
        LayoutStore::recover(root)?;
        let (layout, revision) = LayoutStore::open(root, name)?;
        let mut workbench = Self::new(None, Some(root.to_path_buf()));
        workbench.install_layout(root, name, layout, revision);
        Ok(workbench)
    }

    /// Attaches a durable layout to an existing workbench, keeping any open
    /// schematic so the two canvases can cross-probe each other.
    pub fn with_layout(mut self, root: &Path, name: &str) -> Result<Self, LayoutStoreError> {
        LayoutStore::recover(root)?;
        let (layout, revision) = LayoutStore::open(root, name)?;
        self.install_layout(root, name, layout, revision);
        Ok(self)
    }

    fn install_layout(&mut self, root: &Path, name: &str, layout: Layout, revision: u64) {
        let viewport = fitted_layout_viewport(&layout);
        let (can_undo, can_redo) = layout_history(root, name);
        self.layout = Some(LayoutCanvas {
            scene: LayoutScene::build(&layout, &layout.top, viewport),
            mode: CanvasMode::Select,
            viewport,
            fit: viewport,
            zoom: 1.0,
            selected: None,
            secondary: Vec::new(),
            last_click: None,
            can_undo,
            can_redo,
            hidden_layers: BTreeSet::new(),
            active_layer: None,
            draw_tool: DrawTool::Rectangle,
            draw_drag: None,
            draw_points: Vec::new(),
            draw_cursor: None,
            pcell: None,
            pcell_cursor: None,
            session: Some(LayoutSession {
                pcell_cache: PcellCache::new(root.join(".icstudio/pcell-cache")),
                root: root.to_path_buf(),
                name: name.to_string(),
                revision,
                layout,
                form: None,
            }),
        });
        // Installing a layout clears stale errors, but a display-resources
        // restore failure (missing/corrupt remembered file) stays surfaced.
        self.last_error = self.display_error.clone();
    }

    // --- Stored designs ---

    /// Opens a stored schematic from the bound project root.
    ///
    /// An open layout is kept, so the two canvases can cross-probe.
    pub fn open_stored_schematic(&mut self, name: &str) -> Result<(), SchematicError> {
        let root = self
            .project_root
            .clone()
            .ok_or_else(|| SchematicError("no project root is open".to_string()))?;
        let schematic = SchematicStore::open(&root, name)?;
        self.install_schematic(&root, name, schematic);
        Ok(())
    }

    /// Opens a stored layout from the bound project root.
    ///
    /// Pending journal entries are replayed first; an open schematic is kept.
    pub fn open_stored_layout(&mut self, name: &str) -> Result<(), LayoutStoreError> {
        let root = self.project_root.clone().ok_or_else(|| {
            LayoutStoreError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no project root is open",
            ))
        })?;
        LayoutStore::recover(&root)?;
        let (layout, revision) = LayoutStore::open(&root, name)?;
        self.install_layout(&root, name, layout, revision);
        Ok(())
    }

    /// Opens a persisted result set from `<root>/.icstudio/results/<run>`.
    pub fn open_stored_results(&mut self, run: &str) -> Result<(), icstudio_results::ResultError> {
        let root = self
            .project_root
            .clone()
            .ok_or_else(|| icstudio_results::ResultError("no project root is open".to_string()))?;
        let results = ResultStore::open(&results_directory(&root).join(run))?;
        self.open_results(results);
        Ok(())
    }

    /// Opens a persisted DRC report from `<root>/.icstudio/drc/<run>`.
    pub fn open_stored_drc(&mut self, run: &str) -> Result<(), DrcReportError> {
        let root = self
            .project_root
            .clone()
            .ok_or(DrcReportError::NoProjectRoot)?;
        self.load_drc_report(&root, run)
    }

    /// Opens a stored symbol in the symbol editor.
    pub fn open_stored_symbol(&mut self, name: &str) -> Result<(), SymbolError> {
        let root = self
            .project_root
            .clone()
            .ok_or_else(|| SymbolError("no project root is open".to_string()))?;
        let symbol = SymbolStore::open(&root, name)?;
        self.install_symbol(&root, name, symbol);
        Ok(())
    }

    /// Opens one stored design file by kind.
    fn open_stored(&mut self, kind: StoredKind, name: &str) {
        let outcome = match kind {
            StoredKind::Schematic => self.open_stored_schematic(name).map_err(|e| e.to_string()),
            StoredKind::Layout => self.open_stored_layout(name).map_err(|e| e.to_string()),
            StoredKind::Symbol => self.open_stored_symbol(name).map_err(|e| e.to_string()),
            StoredKind::Results => self.open_stored_results(name).map_err(|e| e.to_string()),
            StoredKind::Drc => self.open_stored_drc(name).map_err(|e| e.to_string()),
        };
        match outcome {
            Ok(()) => self.last_error = None,
            Err(message) => self.last_error = Some(message),
        }
    }

    /// Places a subcircuit instance for a stored symbol: the symbol's pins
    /// become the instance's terminal nets (the symbol palette).
    fn place_symbol(&mut self, symbol_name: &str) {
        let Some(root) = self.project_root.clone() else {
            self.last_error = Some("no project root is open".to_string());
            return;
        };
        let symbol = match SymbolStore::open(&root, symbol_name) {
            Ok(symbol) => symbol,
            Err(error) => {
                self.last_error = Some(error.to_string());
                return;
            }
        };
        let name = self.next_instance_name("X");
        let terminals: Vec<String> = symbol
            .pins()
            .iter()
            .map(|pin| format!("{name}_{}", pin.name()))
            .collect();
        let instance = match Instance::subcircuit(&name, symbol_name, terminals) {
            Ok(instance) => instance,
            Err(error) => {
                self.last_error = Some(error.to_string());
                return;
            }
        };
        if self.add_instance(instance).is_ok() {
            if let Some(canvas) = self.schematic.as_mut() {
                canvas.select_only(&name);
            }
            self.anchor_instance(&name);
        }
    }

    /// Runs ERC over the open schematic and imports the report as markers.
    ///
    /// Returns the number of violations; the marker browser is activated so
    /// the result is visible. Pin directions come from the primitive device
    /// model (voltage sources drive, MOSFET gates receive, passives are
    /// passive) and ports are bidirectional until the IR carries directions.
    pub fn check_open_schematic(&mut self) -> usize {
        let Some(schematic) = self.schematic_in_session().cloned() else {
            self.last_error = Some("no editable schematic is open".to_string());
            return 0;
        };
        let report = erc_check(&erc_netlist(&schematic), &ErcRules::default());
        let revision = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.revision.0)
            .unwrap_or(0);
        self.markers.import_erc(
            &report,
            RunProvenance {
                run_id: "check".to_string(),
                revision,
            },
        );
        self.workspace.activate(PanelKind::Markers);
        self.last_error = None;
        report.len()
    }

    /// Shows a result set on the waveform canvas and activates its browser.
    fn open_results(&mut self, results: ResultSet) {
        self.waveform = Some(WaveformView::new(results));
        self.workspace.activate(PanelKind::Signals);
    }

    /// Imports a VCD file into the waveform view.
    ///
    /// The file is read as text and parsed with the bounded reader in
    /// `icstudio-results` ([`read_vcd`]: at most 256 declared nets and
    /// 1,000,000 samples, `x`/`z` become NaN, timestamps stay in the file's
    /// `$timescale` units). On success the resulting result set replaces the
    /// waveform view, so the signals browser, cursors, and measurements all
    /// work over the imported nets.
    ///
    /// Persistence is automatic when a project root is open: the exact
    /// result set is stored through [`ResultStore`] under
    /// `.icstudio/results/<runId>/` (the reader's manifest run id, currently
    /// `vcd-import`) before the view changes, and the stored-design listing
    /// is refreshed. With no project root nothing is written.
    ///
    /// On any error (unreadable file, malformed or over-bounds VCD, or a
    /// failed persist) the message is recorded in `waveform_error` — rendered
    /// as `error: <message>` in the waveform panels — returned as `Err`, and
    /// the previous waveform view is left unchanged.
    pub fn open_vcd(&mut self, path: &Path) -> Result<(), String> {
        match self.import_vcd(path) {
            Ok(()) => {
                self.waveform_error = None;
                Ok(())
            }
            Err(message) => {
                self.waveform_error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Reads, parses, optionally persists, then opens one VCD file.
    fn import_vcd(&mut self, path: &Path) -> Result<(), String> {
        if path.as_os_str().is_empty() {
            return Err("VCD path is empty".to_string());
        }
        let text = std::fs::read_to_string(path)
            .map_err(|error| format!("cannot read VCD '{}': {error}", path.display()))?;
        let results = read_vcd(&text)
            .map_err(|error| format!("invalid VCD '{}': {error}", path.display()))?;
        if let Some(root) = self.project_root.clone() {
            let run_id = results.manifest().run_id.clone();
            if !valid_run_id(&run_id) {
                return Err(format!(
                    "cannot persist VCD '{}': invalid run id '{run_id}'",
                    path.display()
                ));
            }
            let directory = results_directory(&root).join(&run_id);
            ResultStore::save(&directory, &results).map_err(|error| {
                format!(
                    "cannot persist VCD '{}' under '{}': {error}",
                    path.display(),
                    directory.display()
                )
            })?;
            self.refresh_stored();
        }
        self.open_results(results);
        Ok(())
    }

    /// Exports the current waveform result set as a one-bit VCD file.
    ///
    /// Samples digitize through
    /// [`float_signals_to_vcd_trace`](icstudio_results::float_signals_to_vcd_trace):
    /// `1` at or above `threshold` (or each signal's finite min/max midpoint
    /// when `None`), `0` below, `x` for NaN, with axis values as VCD
    /// timescale units. Parent directories are created as needed.
    ///
    /// On success the confirmation text (`exported VCD '<path>' (N signals)`)
    /// is recorded in `waveform_export_confirmation`, shown in both export
    /// controls, and returned. On any failure (empty path, non-finite
    /// threshold, no waveform results, or an unwritable path) the message is
    /// recorded in `waveform_export_error` — rendered as `error: <message>`
    /// — returned as `Err`, and the waveform view is left unchanged.
    pub fn export_vcd(&mut self, path: &Path, threshold: Option<f64>) -> Result<String, String> {
        match self.write_vcd_export(path, threshold) {
            Ok(confirmation) => {
                self.waveform_export_error = None;
                self.waveform_export_confirmation = Some(confirmation.clone());
                Ok(confirmation)
            }
            Err(message) => {
                self.waveform_export_confirmation = None;
                self.waveform_export_error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Digitizes the current result set and writes it to `path`.
    fn write_vcd_export(&self, path: &Path, threshold: Option<f64>) -> Result<String, String> {
        if path.as_os_str().is_empty() {
            return Err("VCD export path is empty".to_string());
        }
        if let Some(threshold) = threshold
            && !threshold.is_finite()
        {
            return Err(format!(
                "VCD export threshold must be a finite number, found {threshold}"
            ));
        }
        let Some(view) = self.waveform.as_ref() else {
            return Err("no waveform results to export".to_string());
        };
        let signals = view.signals().len();
        let text = write_vcd(&float_signals_to_vcd_trace(view.results(), threshold));
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot export VCD '{}': {error}", path.display()))?;
        }
        std::fs::write(path, &text)
            .map_err(|error| format!("cannot export VCD '{}': {error}", path.display()))?;
        Ok(format!(
            "exported VCD '{}' ({signals} signals)",
            path.display()
        ))
    }

    /// Exports the current waveform result set as a CSV file.
    ///
    /// Rendering follows [`write_csv`](icstudio_results::write_csv): the
    /// first signal's axis drives the rows (other signals resample onto it
    /// by linear interpolation when their axes differ) and NaN samples are
    /// empty fields. Parent directories are created as needed.
    ///
    /// On success the confirmation text (`exported CSV '<path>' (N signals)`)
    /// is recorded in `waveform_csv_export_confirmation`, shown in the CSV
    /// export control, and returned. On any failure (empty path, no
    /// waveform results, or an unwritable path) the message is recorded in
    /// `waveform_csv_export_error` — rendered as `error: <message>` — returned
    /// as `Err`, and the waveform view is left unchanged.
    pub fn export_csv(&mut self, path: &Path) -> Result<String, String> {
        match self.write_csv_export(path) {
            Ok(confirmation) => {
                self.waveform_csv_export_error = None;
                self.waveform_csv_export_confirmation = Some(confirmation.clone());
                Ok(confirmation)
            }
            Err(message) => {
                self.waveform_csv_export_confirmation = None;
                self.waveform_csv_export_error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Renders the current result set to CSV text and writes it to `path`.
    fn write_csv_export(&self, path: &Path) -> Result<String, String> {
        if path.as_os_str().is_empty() {
            return Err("CSV export path is empty".to_string());
        }
        let Some(view) = self.waveform.as_ref() else {
            return Err("no waveform results to export".to_string());
        };
        let signals = view.signals().len();
        let text = write_csv(view.results());
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot export CSV '{}': {error}", path.display()))?;
        }
        std::fs::write(path, &text)
            .map_err(|error| format!("cannot export CSV '{}': {error}", path.display()))?;
        Ok(format!(
            "exported CSV '{}' ({signals} signals)",
            path.display()
        ))
    }

    /// Exports the current waveform result set as a PNG image at the plot
    /// size ([`METRICS`](crate::design_system::METRICS) waveform width and
    /// height). See [`Self::export_png_sized`].
    pub fn export_png(&mut self, path: &Path) -> Result<String, String> {
        self.export_png_sized(
            path,
            metrics.waveform_width as u32,
            metrics.waveform_height as u32,
        )
    }

    /// Exports the current waveform result set as a PNG image of
    /// `width` x `height` pixels.
    ///
    /// Rendering follows [`rasterize_waveform`](icstudio_results::rasterize_waveform)
    /// over every signal of the result set (like the VCD export), in the
    /// workbench waveform colours, then
    /// [`write_png`](icstudio_results::write_png). Parent directories are
    /// created as needed.
    ///
    /// On success the confirmation text (`exported PNG '<path>' (N signals)`)
    /// is recorded in `waveform_png_export_confirmation`, shown in the PNG
    /// export control, and returned. On any failure (empty path, zero
    /// dimensions, no waveform results, or an unwritable path) the message
    /// is recorded in `waveform_png_export_error` — rendered as
    /// `error: <message>` — returned as `Err`, and the waveform view is left
    /// unchanged.
    pub fn export_png_sized(
        &mut self,
        path: &Path,
        width: u32,
        height: u32,
    ) -> Result<String, String> {
        match self.write_png_export(path, width, height) {
            Ok(confirmation) => {
                self.waveform_png_export_error = None;
                self.waveform_png_export_confirmation = Some(confirmation.clone());
                Ok(confirmation)
            }
            Err(message) => {
                self.waveform_png_export_confirmation = None;
                self.waveform_png_export_error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Rasterizes the current result set and writes the PNG to `path`.
    fn write_png_export(&self, path: &Path, width: u32, height: u32) -> Result<String, String> {
        if path.as_os_str().is_empty() {
            return Err("PNG export path is empty".to_string());
        }
        if width == 0 || height == 0 {
            return Err("PNG export dimensions must be positive".to_string());
        }
        let Some(view) = self.waveform.as_ref() else {
            return Err("no waveform results to export".to_string());
        };
        let signals = view.signals().len();
        let colors: Vec<[u8; 3]> = ds::WAVEFORM_COLORS
            .iter()
            .map(|color| {
                [
                    ((color >> 16) & 0xFF) as u8,
                    ((color >> 8) & 0xFF) as u8,
                    (color & 0xFF) as u8,
                ]
            })
            .collect();
        let image = rasterize_waveform(view.results(), width, height, &colors);
        let bytes = write_png(&image);
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("cannot export PNG '{}': {error}", path.display()))?;
        }
        std::fs::write(path, &bytes)
            .map_err(|error| format!("cannot export PNG '{}': {error}", path.display()))?;
        Ok(format!(
            "exported PNG '{}' ({signals} signals)",
            path.display()
        ))
    }

    // --- Symbol editor ---

    /// Opens a durable symbol from a project root for editing.
    ///
    /// Reads through [`SymbolStore::open`] and remembers the root, name and
    /// stored revision, so later edits are revision-checked saves.
    pub fn open_symbol(root: &Path, name: &str) -> Result<Self, SymbolError> {
        let symbol = SymbolStore::open(root, name)?;
        let mut workbench = Self::new(None, Some(root.to_path_buf()));
        workbench.install_symbol(root, name, symbol);
        Ok(workbench)
    }

    /// Attaches a durable symbol to this workbench, keeping any open
    /// schematic so the symbol can be bound to one of its instances.
    pub fn with_symbol(mut self, root: &Path, name: &str) -> Result<Self, SymbolError> {
        let symbol = SymbolStore::open(root, name)?;
        self.install_symbol(root, name, symbol);
        Ok(self)
    }

    fn install_symbol(&mut self, root: &Path, name: &str, symbol: Symbol) {
        self.symbol = Some(SymbolCanvas {
            scene: SymbolScene::layout(&symbol),
            selected: None,
            secondary: Vec::new(),
            session: Some(SymbolSession {
                root: root.to_path_buf(),
                name: name.to_string(),
                revision: symbol.revision(),
                symbol,
                form: None,
            }),
            binding: None,
        });
        self.last_error = None;
    }

    /// Commits a symbol patch through the revision-checked store.
    ///
    /// The patch is applied to a clone and saved with the session revision as
    /// the expected revision; the in-memory symbol, scene and revision only
    /// change after the store accepted it. A rejected patch or stale revision
    /// leaves both memory and disk untouched and records the error for the
    /// inspector.
    fn commit_symbol_patch(&mut self, operations: Vec<SymbolPatchOp>) -> Result<(), SymbolError> {
        let clear_selection = operations.iter().any(|operation| {
            matches!(
                operation,
                SymbolPatchOp::RemovePin(_) | SymbolPatchOp::RemoveShape(_)
            )
        });
        let Some(session) = self
            .symbol
            .as_mut()
            .and_then(|canvas| canvas.session.as_mut())
        else {
            let error = SymbolError("no editable symbol is open".to_string());
            self.last_error = Some(error.to_string());
            return Err(error);
        };
        let outcome = SymbolPatch::new(operations)
            .apply(&session.symbol)
            .and_then(|next| SymbolStore::save(&session.root, session.revision, &next));
        match outcome {
            Ok(saved) => {
                self.adopt_symbol_state(saved, clear_selection);
                Ok(())
            }
            Err(error) => {
                self.last_error = Some(error.to_string());
                Err(error)
            }
        }
    }

    /// Adopts a symbol the store accepted: memory, scene, selection, binding.
    fn adopt_symbol_state(&mut self, saved: Symbol, clear_selection: bool) {
        if let Some(canvas) = self.symbol.as_mut() {
            canvas.scene = SymbolScene::layout(&saved);
            // The pin-to-terminal mapping describes the previous pin list.
            canvas.binding = None;
            canvas.selected = if clear_selection {
                None
            } else {
                match canvas.selected {
                    Some(SymbolElement::Pin(index)) if index >= saved.pins().len() => None,
                    Some(SymbolElement::Shape(index)) if index >= saved.graphics().len() => None,
                    selected => selected,
                }
            };
            // Secondary selections may point past the new lists.
            canvas.secondary.retain(|element| match element {
                SymbolElement::Pin(index) => *index < saved.pins().len(),
                SymbolElement::Shape(index) => *index < saved.graphics().len(),
            });
            if let Some(session) = canvas.session.as_mut() {
                session.revision = saved.revision();
                session.symbol = saved;
            }
        }
        self.last_error = None;
    }

    /// The symbol held by the editing session.
    fn symbol_in_session(&self) -> Option<&Symbol> {
        self.symbol
            .as_ref()?
            .session
            .as_ref()
            .map(|session| &session.symbol)
    }

    /// The single selected symbol pin, by declaration index.
    fn selected_symbol_pin_index(&self) -> Option<usize> {
        match self.symbol.as_ref()?.selected? {
            SymbolElement::Pin(index) => Some(index),
            SymbolElement::Shape(_) => None,
        }
    }

    /// The single selected symbol shape, by drawing index.
    fn selected_symbol_shape_index(&self) -> Option<usize> {
        match self.symbol.as_ref()?.selected? {
            SymbolElement::Shape(index) => Some(index),
            SymbolElement::Pin(_) => None,
        }
    }

    /// Creates the symbol editing form on first render.
    fn ensure_symbol_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self
            .symbol
            .as_mut()
            .and_then(|canvas| canvas.session.as_mut())
        else {
            return;
        };
        if session.form.is_none() {
            session.form = Some(SymbolForm {
                pin_name: cx.new(|cx| InputState::new(window, cx)),
                pin_direction: cx.new(|cx| InputState::new(window, cx)),
                pin_x: cx.new(|cx| InputState::new(window, cx)),
                pin_y: cx.new(|cx| InputState::new(window, cx)),
                move_dx: cx.new(|cx| InputState::new(window, cx)),
                move_dy: cx.new(|cx| InputState::new(window, cx)),
                rect_x1: cx.new(|cx| InputState::new(window, cx)),
                rect_y1: cx.new(|cx| InputState::new(window, cx)),
                rect_x2: cx.new(|cx| InputState::new(window, cx)),
                rect_y2: cx.new(|cx| InputState::new(window, cx)),
            });
        }
    }

    fn symbol_form(&self) -> Option<&SymbolForm> {
        self.symbol.as_ref()?.session.as_ref()?.form.as_ref()
    }

    /// Clears the form fields after a successful edit; a failure is recorded
    /// for the inspector and leaves the fields as typed.
    fn finish_symbol_form(
        &mut self,
        outcome: Result<(), SymbolError>,
        states: impl IntoIterator<Item = Entity<InputState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match outcome {
            Ok(()) => {
                for state in states {
                    state.update(cx, |state, cx| state.set_value("", window, cx));
                }
            }
            Err(error) => self.last_error = Some(error.to_string()),
        }
    }

    /// Reads the add-pin form and appends the pin.
    fn apply_add_pin_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.symbol_form() else {
            return;
        };
        let name = form.pin_name.read(cx).value().to_string();
        let direction = form.pin_direction.read(cx).value().to_string();
        let x = form.pin_x.read(cx).value().to_string();
        let y = form.pin_y.read(cx).value().to_string();
        let states = [
            form.pin_name.clone(),
            form.pin_direction.clone(),
            form.pin_x.clone(),
            form.pin_y.clone(),
        ];
        let outcome = (|| -> Result<(), SymbolError> {
            let direction = PinDirection::parse(direction.trim())?;
            let x = parse_i64("x", &x).map_err(SymbolError)?;
            let y = parse_i64("y", &y).map_err(SymbolError)?;
            let pin = SymbolPin::new(
                name.trim(),
                direction,
                (x, y),
                DEFAULT_SYMBOL_PIN_LENGTH,
                PinShape::Line,
            )?;
            self.commit_symbol_patch(vec![SymbolPatchOp::add_pin(pin)])
        })();
        self.finish_symbol_form(outcome, states, window, cx);
    }

    /// Reads the move form and translates the selected pin.
    fn apply_move_symbol_pin_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.selected_symbol_pin_index() else {
            self.last_error = Some("no pin selected".to_string());
            return;
        };
        let Some((name, position)) = self.symbol_in_session().and_then(|symbol| {
            symbol
                .pins()
                .get(index)
                .map(|pin| (pin.name().to_string(), pin.position()))
        }) else {
            self.last_error = Some(format!("pin {index} does not exist"));
            return;
        };
        let Some((dx, dy)) = self.symbol_form().map(|form| {
            (
                form.move_dx.read(cx).value().to_string(),
                form.move_dy.read(cx).value().to_string(),
            )
        }) else {
            return;
        };
        let outcome = (|| -> Result<(), SymbolError> {
            let dx = parse_i64("dx", &dx).map_err(SymbolError)?;
            let dy = parse_i64("dy", &dy).map_err(SymbolError)?;
            let next = (
                position
                    .0
                    .checked_add(dx)
                    .ok_or_else(|| SymbolError("x overflows i64".to_string()))?,
                position
                    .1
                    .checked_add(dy)
                    .ok_or_else(|| SymbolError("y overflows i64".to_string()))?,
            );
            let operation = SymbolPatchOp::move_pin(name.clone(), next)?;
            self.commit_symbol_patch(vec![operation])
        })();
        if let Err(error) = outcome {
            self.last_error = Some(error.to_string());
        }
    }

    /// Reads the rectangle form and appends an outline rectangle.
    fn apply_add_symbol_rect_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.symbol_form() else {
            return;
        };
        let x1 = form.rect_x1.read(cx).value().to_string();
        let y1 = form.rect_y1.read(cx).value().to_string();
        let x2 = form.rect_x2.read(cx).value().to_string();
        let y2 = form.rect_y2.read(cx).value().to_string();
        let states = [
            form.rect_x1.clone(),
            form.rect_y1.clone(),
            form.rect_x2.clone(),
            form.rect_y2.clone(),
        ];
        let outcome = (|| -> Result<(), SymbolError> {
            let a = (
                parse_i64("x1", &x1).map_err(SymbolError)?,
                parse_i64("y1", &y1).map_err(SymbolError)?,
            );
            let b = (
                parse_i64("x2", &x2).map_err(SymbolError)?,
                parse_i64("y2", &y2).map_err(SymbolError)?,
            );
            self.commit_symbol_patch(vec![SymbolPatchOp::add_shape(SymbolShape::Rect {
                a,
                b,
                filled: false,
            })])
        })();
        self.finish_symbol_form(outcome, states, window, cx);
    }

    /// Removes the selected pin through the revision-checked store.
    fn remove_selected_symbol_pin(&mut self) {
        let Some(index) = self.selected_symbol_pin_index() else {
            self.last_error = Some("no pin selected".to_string());
            return;
        };
        let Some(name) = self
            .symbol_in_session()
            .and_then(|symbol| symbol.pins().get(index))
            .map(|pin| pin.name().to_string())
        else {
            self.last_error = Some(format!("pin {index} does not exist"));
            return;
        };
        match SymbolPatchOp::remove_pin(name) {
            Ok(operation) => {
                let _ = self.commit_symbol_patch(vec![operation]);
            }
            Err(error) => self.last_error = Some(error.to_string()),
        }
    }

    /// Removes the selected shape through the revision-checked store.
    fn remove_selected_symbol_shape(&mut self) {
        let Some(index) = self.selected_symbol_shape_index() else {
            self.last_error = Some("no shape selected".to_string());
            return;
        };
        let _ = self.commit_symbol_patch(vec![SymbolPatchOp::remove_shape(index)]);
    }

    /// Binds the opened symbol's pins to the selected schematic instance and
    /// records the ordered mapping or the mismatch message.
    fn bind_symbol_to_selected_instance(&mut self) {
        let result = (|| -> Result<PinBinding, String> {
            let instance = self
                .selected_instance_name()
                .ok_or_else(|| "no schematic instance selected".to_string())?;
            let schematic = self
                .schematic_in_session()
                .ok_or_else(|| "no editable schematic is open".to_string())?;
            let symbol = self
                .symbol_in_session()
                .ok_or_else(|| "no editable symbol is open".to_string())?;
            schematic
                .bind_symbol(symbol, &instance)
                .map_err(|error| error.to_string())
        })();
        if let Some(canvas) = self.symbol.as_mut() {
            canvas.binding = Some(result);
        }
    }

    /// Opens a persisted DRC report into a fresh workbench.
    ///
    /// Reads `<root>/.icstudio/drc/<run_id>/report.json` through
    /// [`DrcReport::from_json`]. The marker browser is independent of a layout:
    /// with no layout open the list still renders and the canvas explains that
    /// there is nothing to overlay.
    pub fn open_drc_report(root: &Path, run_id: &str) -> Result<Self, DrcReportError> {
        let mut workbench = Self::new(None, Some(root.to_path_buf()));
        workbench.load_drc_report(root, run_id)?;
        Ok(workbench)
    }

    /// Imports a persisted DRC report into the unified marker database.
    pub fn load_drc_report(&mut self, root: &Path, run_id: &str) -> Result<(), DrcReportError> {
        let report = read_drc_report(root, run_id)?;
        let revision = self
            .snapshot
            .as_ref()
            .map(|snapshot| snapshot.revision.0)
            .unwrap_or(0);
        self.markers.import_drc(
            &report,
            RunProvenance {
                run_id: run_id.to_string(),
                revision,
            },
        );
        self.marker_layout = Some(report.layout.clone());
        self.last_drc_run = Some(run_id.to_string());
        // The marker browser is the reason the report was loaded.
        self.workspace.activate(PanelKind::Markers);
        Ok(())
    }

    /// Imports an ERC report into the unified marker database.
    pub fn load_erc_report(&mut self, report: &ErcReport, run_id: &str) {
        self.markers.import_erc(
            report,
            RunProvenance {
                run_id: run_id.to_string(),
                revision: self.marker_revision(),
            },
        );
        self.workspace.activate(PanelKind::Markers);
    }

    /// Imports an LVS mismatch report into the unified marker database.
    pub fn load_lvs_report(&mut self, report: &LvsReport, run_id: &str) {
        self.markers.import_lvs(
            report,
            RunProvenance {
                run_id: run_id.to_string(),
                revision: self.marker_revision(),
            },
        );
        self.workspace.activate(PanelKind::Markers);
    }

    fn marker_revision(&self) -> u64 {
        self.snapshot
            .as_ref()
            .map(|snapshot| snapshot.revision.0)
            .unwrap_or(0)
    }

    /// Selects a marker everywhere: list, info pane, canvas zoom, and probe.
    fn select_marker(&mut self, id: MarkerId) {
        self.marker_selected = Some(id);
        self.zoom_to_marker(id);
        self.probe_marker(id);
        self.markers.set_visited(id, true);
    }

    /// Moves the selection through the filtered list, wrapping.
    fn step_marker(&mut self, delta: isize) {
        let visible: Vec<MarkerId> = self
            .markers
            .query(&self.marker_filter)
            .iter()
            .map(|marker| marker.id)
            .collect();
        if visible.is_empty() {
            return;
        }
        let index = self
            .marker_selected
            .and_then(|id| visible.iter().position(|candidate| *candidate == id));
        let next = match index {
            Some(index) => (index as isize + delta).rem_euclid(visible.len() as isize) as usize,
            None => 0,
        };
        self.select_marker(visible[next]);
    }

    /// Centres the layout canvas on a marker's geometry, when it has one.
    fn zoom_to_marker(&mut self, id: MarkerId) {
        let Some(geometry) = self.markers.get(id).and_then(|marker| marker.geometry) else {
            return;
        };
        let Some(layout) = self.layout.as_mut() else {
            return;
        };
        let (center_x, center_y) = geometry.center();
        layout.viewport.offset_x =
            layout.viewport.width / 2.0 - center_x as f32 * layout.viewport.scale;
        layout.viewport.offset_y =
            layout.viewport.height / 2.0 - center_y as f32 * layout.viewport.scale;
        if let Some(session) = layout.session.as_ref() {
            layout.scene =
                LayoutScene::build(&session.layout, &session.layout.top, layout.viewport);
        }
    }

    /// Cross-probes a marker's anchor net/cell in both views.
    fn probe_marker(&mut self, id: MarkerId) {
        let Some(marker) = self.markers.get(id) else {
            return;
        };
        let labels: BTreeSet<String> = std::iter::once(marker.anchor.text().to_string()).collect();
        self.set_cross_probe(ProbeSource::Schematic, labels);
    }

    /// Waives the selected marker; the reason comes from the waiver field.
    fn waive_selected_marker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.marker_selected else {
            self.last_error = Some("no marker selected".to_string());
            return;
        };
        let reason = self
            .marker_waiver_reason
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default();
        match self.markers.waive(id, &reason) {
            Ok(()) => {
                self.last_error = None;
                if let Some(state) = self.marker_waiver_reason.clone() {
                    state.update(cx, |state, cx| state.set_value("", window, cx));
                }
            }
            Err(error) => self.last_error = Some(error.to_string()),
        }
    }

    /// Removes the waiver of the selected marker.
    fn unwaive_selected_marker(&mut self) {
        let Some(id) = self.marker_selected else {
            return;
        };
        if self.markers.unwaive(id) {
            self.last_error = None;
        }
    }

    /// Creates the waiver reason input on first render.
    fn ensure_marker_waiver_reason(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marker_waiver_reason.is_none() {
            self.marker_waiver_reason = Some(cx.new(|cx| InputState::new(window, cx)));
        }
    }

    /// Recreates the multi-edit inputs when the selection changes and adds one
    /// per common field.
    fn ensure_multi_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.multi_target() else {
            self.multi_inputs.clear();
            self.multi_signature.clear();
            return;
        };
        let signature = format!("{target:?}");
        if self.multi_signature != signature {
            self.multi_signature = signature;
            self.multi_inputs.clear();
            self.multi_error = None;
        }
        for field in self.multi_fields(&target) {
            self.multi_inputs
                .entry(field.key)
                .or_insert_with(|| cx.new(|cx| InputState::new(window, cx)));
        }
    }

    // --- Staged multi-object editing ---

    /// What the multi-edit panel is editing, when several objects are
    /// selected on one canvas (first matching canvas wins).
    fn multi_target(&self) -> Option<MultiTarget> {
        if let Some(canvas) = &self.schematic
            && canvas.selected.len() > 1
        {
            return Some(MultiTarget::Schematic(
                canvas.selected.iter().map(str::to_string).collect(),
            ));
        }
        if let Some(canvas) = &self.layout {
            let shapes: Vec<ShapeKey> = canvas
                .selected_entries()
                .iter()
                .filter_map(|entry| match entry {
                    LayoutSelection::Shape(key) => Some(key.clone()),
                    LayoutSelection::Instance(_) => None,
                })
                .collect();
            if shapes.len() > 1 {
                return Some(MultiTarget::Layout(shapes));
            }
        }
        if let Some(canvas) = &self.symbol {
            let pins: Vec<String> = canvas
                .selected_elements()
                .iter()
                .filter_map(|element| match element {
                    SymbolElement::Pin(index) => {
                        canvas.scene.pin(*index).map(|pin| pin.name().to_string())
                    }
                    SymbolElement::Shape(_) => None,
                })
                .collect();
            if pins.len() > 1 {
                return Some(MultiTarget::Symbol(pins));
            }
        }
        None
    }

    /// Common editable fields of a multi-edit target.
    fn multi_fields(&self, target: &MultiTarget) -> Vec<CommonField> {
        match target {
            MultiTarget::Schematic(names) => {
                let Some(canvas) = self.schematic.as_ref() else {
                    return Vec::new();
                };
                let instances: Vec<&SceneInstance> = names
                    .iter()
                    .filter_map(|name| canvas.scene.instance(name))
                    .collect();
                schematic_fields(&instances)
            }
            MultiTarget::Layout(keys) => self.layout_fields(keys),
            MultiTarget::Symbol(names) => self.symbol_fields(names),
        }
    }

    /// Common fields of selected layout shapes (from the durable layout).
    fn layout_fields(&self, keys: &[ShapeKey]) -> Vec<CommonField> {
        let Some(layout) = self
            .layout
            .as_ref()
            .and_then(|canvas| canvas.session.as_ref())
            .map(|session| &session.layout)
        else {
            return Vec::new();
        };
        let shapes: Vec<&LayoutShape> = keys
            .iter()
            .filter_map(|key| crate::layout_edit::shape_at(layout, key))
            .collect();
        if shapes.is_empty() {
            return Vec::new();
        }
        let mut fields = Vec::new();
        if let Some(field) = common_field(
            "layer",
            FieldKind::Unsigned,
            shapes.iter().map(|shape| shape.layer.to_string()),
        ) {
            fields.push(field);
        }
        if let Some(field) = common_field(
            "datatype",
            FieldKind::Unsigned,
            shapes.iter().map(|shape| shape.datatype.to_string()),
        ) {
            fields.push(field);
        }
        let origins: Vec<(i64, i64)> = shapes
            .iter()
            .map(|shape| geometry_origin(&shape.geometry))
            .collect();
        if let Some(field) = common_field(
            "x",
            FieldKind::Integer,
            origins.iter().map(|(x, _)| x.to_string()),
        ) {
            fields.push(field);
        }
        if let Some(field) = common_field(
            "y",
            FieldKind::Integer,
            origins.iter().map(|(_, y)| y.to_string()),
        ) {
            fields.push(field);
        }
        fields
    }

    /// Common fields of selected symbol pins (from the durable symbol).
    fn symbol_fields(&self, names: &[String]) -> Vec<CommonField> {
        let Some(symbol) = self
            .symbol
            .as_ref()
            .and_then(|canvas| canvas.session.as_ref())
            .map(|session| &session.symbol)
        else {
            return Vec::new();
        };
        let pins: Vec<&SymbolPin> = names.iter().filter_map(|name| symbol.pin(name)).collect();
        if pins.is_empty() {
            return Vec::new();
        }
        let mut fields = Vec::new();
        if let Some(field) = common_field(
            "x",
            FieldKind::Integer,
            pins.iter().map(|pin| pin.position().0.to_string()),
        ) {
            fields.push(field);
        }
        if let Some(field) = common_field(
            "y",
            FieldKind::Integer,
            pins.iter().map(|pin| pin.position().1.to_string()),
        ) {
            fields.push(field);
        }
        fields
    }

    /// Applies every staged multi-edit field to the selection as one
    /// revision-checked transaction.
    fn apply_multi_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.multi_target() else {
            return;
        };
        let fields = self.multi_fields(&target);
        let mut staged = StagedEdit::new(&fields);
        for field in &fields {
            if let Some(input) = self.multi_inputs.get(&field.key) {
                let text = input.read(cx).value().to_string();
                if !text.is_empty() {
                    staged.stage(&field.key, &text);
                }
            }
        }
        if !staged.is_valid() {
            self.multi_error = Some(
                staged
                    .first_error()
                    .unwrap_or("a field is invalid")
                    .to_string(),
            );
            cx.notify();
            return;
        }
        let edits: BTreeMap<String, String> = staged
            .staged()
            .into_iter()
            .map(|(key, value)| (key.to_string(), value.to_string()))
            .collect();
        self.commit_multi_edit(target, edits, window, cx);
    }

    /// Applies one field to every selected object (Apply to all).
    fn apply_multi_field(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.multi_target() else {
            return;
        };
        let Some(input) = self.multi_inputs.get(key) else {
            self.multi_error = Some(format!("no editor for '{key}'"));
            cx.notify();
            return;
        };
        let kind = self
            .multi_fields(&target)
            .into_iter()
            .find(|field| field.key == key)
            .map(|field| field.kind)
            .unwrap_or(FieldKind::Text);
        let text = input.read(cx).value().to_string();
        if text.is_empty() {
            self.multi_error = Some(format!("'{key}' is empty"));
            cx.notify();
            return;
        }
        match kind.validate(&text) {
            Ok(normalized) => {
                let mut edits = BTreeMap::new();
                edits.insert(key.to_string(), normalized);
                self.commit_multi_edit(target, edits, window, cx);
            }
            Err(error) => {
                self.multi_error = Some(error);
                cx.notify();
            }
        }
    }

    /// Commits a set of field edits to the selection and clears the editors
    /// on success.
    fn commit_multi_edit(
        &mut self,
        target: MultiTarget,
        edits: BTreeMap<String, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if edits.is_empty() {
            self.multi_error = Some("nothing staged".to_string());
            cx.notify();
            return;
        }
        match self.apply_multi(&target, &edits) {
            Ok(()) => {
                self.multi_error = None;
                for input in self.multi_inputs.values() {
                    input.update(cx, |state, cx| state.set_value("", window, cx));
                }
            }
            Err(error) => self.multi_error = Some(error),
        }
        cx.notify();
    }

    /// Dispatches a multi-edit to the target's revision-checked path.
    fn apply_multi(
        &mut self,
        target: &MultiTarget,
        edits: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        match target {
            MultiTarget::Schematic(_) => self.apply_schematic_multi(edits),
            MultiTarget::Layout(keys) => self.apply_layout_multi(keys, edits),
            MultiTarget::Symbol(names) => self.apply_symbol_multi(names, edits),
        }
    }

    /// Applies edits to several layout shapes and saves them once.
    fn apply_layout_multi(
        &mut self,
        keys: &[ShapeKey],
        edits: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let operations = {
            let session = self
                .layout
                .as_ref()
                .and_then(|canvas| canvas.session.as_ref())
                .ok_or_else(|| "no editable layout is open".to_string())?;
            // Descending shape index: removals and moves never shift a later
            // operation's index.
            let mut keys = keys.to_vec();
            keys.sort_by(|a, b| {
                b.instance_path()
                    .cmp(a.instance_path())
                    .then(b.shape_index().cmp(&a.shape_index()))
            });
            let mut operations = Vec::new();
            let mut additions = Vec::new();
            for key in &keys {
                let shape = crate::layout_edit::shape_at(&session.layout, key)
                    .ok_or_else(|| format!("shape {} no longer exists", key.shape_index()))?;
                let origin = geometry_origin(&shape.geometry);
                let mut layer = shape.layer;
                let mut datatype = shape.datatype;
                let mut dx = 0;
                let mut dy = 0;
                for (field, value) in edits {
                    match field.as_str() {
                        "layer" => {
                            layer = value
                                .parse::<u16>()
                                .map_err(|_| format!("'{value}' is not a layer"))?
                        }
                        "datatype" => {
                            datatype = value
                                .parse::<u16>()
                                .map_err(|_| format!("'{value}' is not a datatype"))?
                        }
                        "x" => {
                            let x = value
                                .parse::<i64>()
                                .map_err(|_| format!("'{value}' is not an integer"))?;
                            dx = x - origin.0;
                        }
                        "y" => {
                            let y = value
                                .parse::<i64>()
                                .map_err(|_| format!("'{value}' is not an integer"))?;
                            dy = y - origin.1;
                        }
                        other => return Err(format!("unknown field '{other}'")),
                    }
                }
                if dx != 0 || dy != 0 {
                    operations.push(LayoutOperation::MoveShape {
                        instance_path: key.instance_path().to_vec(),
                        shape_index: key.shape_index(),
                        dx,
                        dy,
                    });
                }
                if layer != shape.layer || datatype != shape.datatype {
                    operations.push(LayoutOperation::RemoveShape {
                        instance_path: key.instance_path().to_vec(),
                        shape_index: key.shape_index(),
                    });
                    additions.push((
                        key.instance_path().to_vec(),
                        LayoutShape {
                            layer,
                            datatype,
                            geometry: shape.geometry.clone(),
                        },
                    ));
                }
            }
            for (instance_path, shape) in additions {
                let cell = crate::layout_edit::cell_name_at(&session.layout, &instance_path)
                    .ok_or_else(|| "owning cell does not exist".to_string())?;
                operations.push(LayoutOperation::AddShape { cell, shape });
            }
            operations
        };
        self.commit_layout_operations(operations)
    }

    /// Applies edits to several symbol pins and saves them once.
    fn apply_symbol_multi(
        &mut self,
        names: &[String],
        edits: &BTreeMap<String, String>,
    ) -> Result<(), String> {
        let operations = {
            let session = self
                .symbol
                .as_ref()
                .and_then(|canvas| canvas.session.as_ref())
                .ok_or_else(|| "no editable symbol is open".to_string())?;
            let mut operations = Vec::new();
            for name in names {
                let pin = session
                    .symbol
                    .pin(name)
                    .ok_or_else(|| format!("pin '{name}' does not exist"))?;
                let mut x = pin.position().0;
                let mut y = pin.position().1;
                for (field, value) in edits {
                    match field.as_str() {
                        "x" => {
                            x = value
                                .parse::<i64>()
                                .map_err(|_| format!("'{value}' is not an integer"))?
                        }
                        "y" => {
                            y = value
                                .parse::<i64>()
                                .map_err(|_| format!("'{value}' is not an integer"))?
                        }
                        other => return Err(format!("unknown field '{other}'")),
                    }
                }
                if (x, y) != pin.position() {
                    operations.push(
                        SymbolPatchOp::move_pin(name.clone(), (x, y))
                            .map_err(|error| error.to_string())?,
                    );
                }
            }
            operations
        };
        if operations.is_empty() {
            return Ok(());
        }
        self.commit_symbol_patch(operations)
            .map_err(|error| error.to_string())
    }

    /// Applies several layout operations to one candidate and saves once.
    fn commit_layout_operations(&mut self, operations: Vec<LayoutOperation>) -> Result<(), String> {
        let Some(session) = self
            .layout
            .as_mut()
            .and_then(|canvas| canvas.session.as_mut())
        else {
            let message = "no editable layout is open".to_string();
            self.last_error = Some(message.clone());
            return Err(message);
        };
        let description = operations
            .iter()
            .map(LayoutOperation::describe)
            .collect::<Vec<_>>()
            .join("; ");
        let outcome = operations
            .iter()
            .try_fold(session.layout.clone(), |layout, operation| {
                edit_layout(&layout, operation)
            })
            .map_err(|error| error.to_string())
            .and_then(|next| {
                LayoutStore::save_at_described(&session.root, session.revision, &next, &description)
                    .map(|revision| (next, revision))
                    .map_err(|error| error.to_string())
            });
        match outcome {
            Ok((next, revision)) => {
                self.adopt_layout_state(next, revision, false);
                Ok(())
            }
            Err(message) => {
                self.last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Rebuilds every selected instance with the edited fields and saves them
    /// as ONE patch: one revision, or no change at all.
    fn apply_schematic_multi(&mut self, edits: &BTreeMap<String, String>) -> Result<(), String> {
        let operations = {
            let session = self
                .schematic
                .as_ref()
                .and_then(|canvas| canvas.session.as_ref())
                .ok_or_else(|| "no editable schematic is open".to_string())?;
            let names: Vec<String> = self
                .schematic
                .as_ref()
                .map(|canvas| canvas.selected.iter().map(str::to_string).collect())
                .unwrap_or_default();
            if names.len() < 2 {
                return Err("select at least two instances".to_string());
            }
            let mut operations = Vec::new();
            for name in &names {
                let instance = session
                    .schematic
                    .instances()
                    .get(name)
                    .ok_or_else(|| format!("instance '{name}' does not exist"))?;
                let mut master = instance.master().text();
                let mut model = instance.model_or_value().to_string();
                let mut terminals = instance.terminals().to_vec();
                let mut parameters = instance.parameters().clone();
                for (key, value) in edits {
                    match key.as_str() {
                        "master" => master = value.clone(),
                        "model" => model = value.clone(),
                        "terminals" => {
                            terminals = value
                                .split(',')
                                .map(|terminal| terminal.trim().to_string())
                                .collect()
                        }
                        other if other.starts_with("param:") => {
                            parameters.insert(other["param:".len()..].to_string(), value.clone());
                        }
                        other => return Err(format!("unknown field '{other}'")),
                    }
                }
                let master = Master::parse(&master).map_err(|error| error.to_string())?;
                let rebuilt = Instance::from_parts(name, master, terminals, model, parameters)
                    .map_err(|error| error.to_string())?;
                operations.push(PatchOp::remove_instance(name).map_err(|error| error.to_string())?);
                operations.push(PatchOp::AddInstance(rebuilt));
            }
            operations
        };
        self.apply_patch(operations)
            .map_err(|error| error.to_string())
    }

    // --- Review findings ---

    /// Loads a reviewer artifact (JSON or SARIF-like), replacing any previous
    /// one, and opens the Review panel.
    pub fn load_review(&mut self, text: &str) {
        match review::parse(text) {
            Ok(artifact) => {
                self.review = Some(artifact);
                self.review_state = ReviewState::new();
                self.review_error = None;
                self.workspace.activate(PanelKind::Review);
            }
            Err(error) => self.review_error = Some(error.to_string()),
        }
    }

    /// Builder form of [`Workbench::load_review`].
    pub fn with_review(mut self, text: &str) -> Self {
        self.load_review(text);
        self
    }

    /// Creates the review path filter input on first render.
    fn ensure_review_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.review_path.is_none() {
            self.review_path = Some(cx.new(|cx| InputState::new(window, cx)));
        }
    }

    /// Applies the typed path filter to the review list.
    fn apply_review_path(&mut self, cx: &mut Context<Self>) {
        let path = self
            .review_path
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default();
        self.review_state.filter.path = path;
    }

    /// Selects a finding and links its design anchor to the canvas probe.
    fn select_review_finding(&mut self, id: FindingId) {
        self.review_state.selected = Some(id);
        let anchor = self
            .review
            .as_ref()
            .and_then(|artifact| artifact.findings.iter().find(|finding| finding.id == id))
            .and_then(|finding| finding.anchor.clone());
        if let Some(anchor) = anchor {
            let labels: BTreeSet<String> = std::iter::once(anchor).collect();
            self.set_cross_probe(ProbeSource::Schematic, labels);
        }
    }

    /// Applies a disposition to every finding of the selected finding's group.
    fn bulk_review(&mut self, disposition: Disposition) {
        let Some(selected) = self.review_state.selected else {
            self.review_error = Some("no finding selected".to_string());
            return;
        };
        let Some(artifact) = self.review.as_ref() else {
            return;
        };
        let Some(finding) = artifact
            .findings
            .iter()
            .find(|finding| finding.id == selected)
        else {
            return;
        };
        let ids: Vec<FindingId> = artifact
            .findings
            .iter()
            .filter(|candidate| candidate.group == finding.group)
            .map(|candidate| candidate.id)
            .collect();
        self.review_state.bulk(ids, disposition);
    }

    /// Files the selected finding through the Atlassian CLI.
    ///
    /// The draft is deterministic ([`review::draft_issue`]); this only spawns
    /// the CLI on an explicit click and reports its output.
    fn file_review_issue(&mut self) {
        let Some(finding) = self.selected_review_finding() else {
            self.review_error = Some("no finding selected".to_string());
            return;
        };
        let draft: IssueDraft = review::draft_issue(finding);
        let space_key = std::env::var("ICSTUDIO_JIRA_SPACE").unwrap_or_else(|_| "IC".to_string());
        let command = review::jira_command(&draft, &space_key);
        match std::process::Command::new(&command[0])
            .args(&command[1..])
            .output()
        {
            Ok(output) if output.status.success() => {
                self.review_error = None;
                self.last_error = Some(format!("filed issue: {}", draft.title));
            }
            Ok(output) => {
                self.review_error = Some(format!(
                    "issue not filed: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ));
            }
            Err(error) => {
                self.review_error = Some(format!("cannot run {}: {error}", command[0]));
            }
        }
    }

    /// The selected finding, if one is selected.
    fn selected_review_finding(&self) -> Option<&review::Finding> {
        let selected = self.review_state.selected?;
        self.review
            .as_ref()?
            .findings
            .iter()
            .find(|finding| finding.id == selected)
    }

    /// Builder form of [`Workbench::load_drc_report`], for chaining after
    /// [`Workbench::open_layout`].
    pub fn with_drc_report(mut self, root: &Path, run_id: &str) -> Result<Self, DrcReportError> {
        self.load_drc_report(root, run_id)?;
        Ok(self)
    }

    /// Commits one layout operation through the revision-checked store.
    ///
    /// The candidate layout is built purely, saved with the session revision as
    /// the expected revision (recording the operation in the durable history),
    /// and only adopted (memory, scene, selection) after the store accepted it.
    /// A stale revision or invalid operation leaves both memory and disk
    /// untouched and records the error for the inspector.
    fn commit_layout_operation(&mut self, operation: LayoutOperation) -> Result<(), String> {
        let Some(session) = self
            .layout
            .as_mut()
            .and_then(|canvas| canvas.session.as_mut())
        else {
            let message = "no editable layout is open".to_string();
            self.last_error = Some(message.clone());
            return Err(message);
        };
        let description = operation.describe();
        let outcome = edit_layout(&session.layout, &operation)
            .map_err(|error| error.to_string())
            .and_then(|next| {
                LayoutStore::save_at_described(&session.root, session.revision, &next, &description)
                    .map(|revision| (next, revision))
                    .map_err(|error| error.to_string())
            });
        match outcome {
            Ok((next, revision)) => {
                let removed = matches!(operation, LayoutOperation::RemoveShape { .. });
                self.adopt_layout_state(next, revision, removed);
                Ok(())
            }
            Err(message) => {
                self.last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Adopts a layout the store accepted: memory, scene, selection, probe.
    ///
    /// `clear_selection` drops the selected shape key even when it still
    /// resolves (a removal shifts later shapes into the removed index).
    fn adopt_layout_state(&mut self, layout: Layout, revision: u64, clear_selection: bool) {
        if let Some(canvas) = self.layout.as_mut() {
            let viewport = canvas.viewport;
            canvas.scene = LayoutScene::build(&layout, &layout.top, viewport);
            if let Some(session) = canvas.session.as_mut() {
                session.layout = layout;
                session.revision = revision;
            }
            if clear_selection
                || canvas
                    .selected
                    .as_ref()
                    .is_some_and(|selection| match selection {
                        LayoutSelection::Shape(key) => canvas.scene.shape(key).is_none(),
                        LayoutSelection::Instance(path) => {
                            !instance_occurrence_present(&canvas.scene, path)
                        }
                    })
            {
                canvas.selected = None;
            }
            canvas.secondary.retain(|selection| match selection {
                LayoutSelection::Shape(key) => canvas.scene.shape(key).is_some(),
                LayoutSelection::Instance(path) => instance_occurrence_present(&canvas.scene, path),
            });
            let history = canvas
                .session
                .as_ref()
                .map(|session| layout_history(&session.root, &session.name))
                .unwrap_or((false, false));
            canvas.can_undo = history.0;
            canvas.can_redo = history.1;
        }
        self.refresh_cross_probe();
        self.last_error = None;
    }

    /// Undoes the last committed layout state through the store.
    fn undo_layout(&mut self) -> Result<(), String> {
        self.step_layout_history(true)
    }

    /// Redoes the next layout state through the store.
    fn redo_layout(&mut self) -> Result<(), String> {
        self.step_layout_history(false)
    }

    fn step_layout_history(&mut self, undo: bool) -> Result<(), String> {
        let Some(session) = self
            .layout
            .as_ref()
            .and_then(|canvas| canvas.session.as_ref())
        else {
            let message = "no editable layout is open".to_string();
            self.last_error = Some(message.clone());
            return Err(message);
        };
        let outcome = if undo {
            LayoutStore::undo_layout(&session.root, &session.name, session.revision)
        } else {
            LayoutStore::redo_layout(&session.root, &session.name, session.revision)
        };
        match outcome {
            Ok((layout, revision)) => {
                self.adopt_layout_state(layout, revision, false);
                Ok(())
            }
            Err(error) => {
                let message = error.to_string();
                self.last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    fn selected_shape_key(&self) -> Option<ShapeKey> {
        self.layout.as_ref()?.selected.as_ref()?.shape().cloned()
    }

    // --- Cross-probing ---

    /// Recomputes the cross-probe matches after a scene or selection change.
    fn refresh_cross_probe(&mut self) {
        let Some((source, labels)) = self
            .cross_probe
            .as_ref()
            .map(|probe| (probe.source, probe.labels.clone()))
        else {
            return;
        };
        self.set_cross_probe(source, labels);
    }

    /// Records a cross-probe for `labels` and resolves the matches in both views.
    fn set_cross_probe(&mut self, source: ProbeSource, labels: BTreeSet<String>) {
        let shapes = self
            .layout
            .as_ref()
            .map(|canvas| crate::cross_probe::matching_shapes(&canvas.scene, &labels))
            .unwrap_or_default();
        let instances = self
            .schematic
            .as_ref()
            .map(|canvas| crate::cross_probe::matching_instances(&canvas.scene, &labels))
            .unwrap_or_default();
        self.cross_probe = Some(CrossProbe {
            source,
            labels,
            shapes,
            instances,
        });
    }

    /// Cross-probes a selected schematic instance (its name and terminal nets).
    fn probe_schematic_instance(&mut self, instance: &str) {
        let Some(scene) = self.schematic.as_ref().map(|canvas| &canvas.scene) else {
            return;
        };
        let labels = crate::cross_probe::instance_labels(scene, instance);
        self.set_cross_probe(ProbeSource::Schematic, labels);
    }

    /// Cross-probes a routed schematic net.
    fn probe_schematic_net(&mut self, net: &str) {
        self.set_cross_probe(ProbeSource::Schematic, crate::cross_probe::net_labels(net));
    }

    // --- Hierarchy-aware selection and net highlighting ---

    /// Breadcrumb trail of the current selection.
    ///
    /// A hierarchy selection reads library/cell/view; a canvas selection
    /// reads document/object (or the full cell path for a layout shape).
    fn breadcrumb(&self) -> Vec<String> {
        if let Some(selection) = &self.selection {
            return selection.path.split('/').map(str::to_string).collect();
        }
        if let Some(canvas) = &self.schematic
            && let Some(primary) = canvas.selected.primary()
        {
            return vec![canvas.scene.name().to_string(), primary.to_string()];
        }
        if let Some(canvas) = &self.layout {
            match &canvas.selected {
                Some(LayoutSelection::Instance(path)) => {
                    return std::iter::once(canvas.scene.top().to_string())
                        .chain(path.iter().cloned())
                        .collect();
                }
                Some(LayoutSelection::Shape(key)) => {
                    if let Some(shape) = canvas.scene.shape(key) {
                        return shape
                            .cell_path_text()
                            .split(" / ")
                            .map(str::to_string)
                            .collect();
                    }
                }
                None => {}
            }
        }
        Vec::new()
    }

    /// Layout selection at a click point, honouring the hierarchy policy.
    fn cycle_layout_selection(&mut self, position: gpui_kit::Point<gpui_kit::Pixels>, add: bool) {
        let hierarchy = self.hierarchy_mode;
        let local = self.canvas_local(position);
        let x = local.0 - self.layout_canvas_left();
        let y = local.1;
        let Some(canvas) = self.layout.as_mut() else {
            return;
        };
        // Every shape whose canvas bbox contains the point, in draw order.
        let candidates: Vec<ShapeKey> = canvas
            .scene
            .shapes()
            .iter()
            .filter(|shape| {
                let bbox = shape.bbox();
                x >= bbox.x && x <= bbox.x + bbox.width && y >= bbox.y && y <= bbox.y + bbox.height
            })
            .map(ShapeRef::key)
            .collect();
        let same_point = canvas.last_click.is_some_and(|(last_x, last_y)| {
            (last_x - x).abs() <= space.xs && (last_y - y).abs() <= space.xs
        });
        // Repeated clicks at one point walk down the overlap stack.
        let current = canvas.selected.as_ref().and_then(LayoutSelection::shape);
        let current_index =
            current.and_then(|key| candidates.iter().position(|candidate| candidate == key));
        let next = match (same_point, current_index) {
            (true, Some(index)) if candidates.len() > 1 => {
                Some(candidates[(index + candidates.len() - 1) % candidates.len()].clone())
            }
            _ => candidates.last().cloned(),
        };
        canvas.last_click = Some((x, y));
        let Some(key) = next else {
            return;
        };
        let shape = canvas.scene.shape(&key).cloned();
        let selection = shape.map(|shape| resolve_layout_selection(hierarchy, &shape));
        if let Some(selection) = selection.clone() {
            canvas.select_layout(selection, add);
        }

        let Some(selection) = selection else {
            return;
        };
        let labels = match &selection {
            LayoutSelection::Shape(key) => {
                self.probe_layout_shape(key);
                self.layout
                    .as_ref()
                    .and_then(|canvas| canvas.scene.shape(key))
                    .map(crate::cross_probe::shape_labels)
                    .unwrap_or_default()
            }
            LayoutSelection::Instance(path) => {
                let labels: BTreeSet<String> = path.iter().cloned().collect();
                self.set_cross_probe(ProbeSource::Layout, labels.clone());
                labels
            }
        };
        if self.mode() == CanvasMode::Probe
            && let Some(net) = self.net_for_labels(&labels)
        {
            self.probe_net(&net);
        }
    }

    /// Net attached to a set of hierarchy labels, through the schematic pins.
    fn net_for_labels(&self, labels: &BTreeSet<String>) -> Option<String> {
        let scene = &self.schematic.as_ref()?.scene;
        scene
            .instances()
            .iter()
            .flat_map(|instance| instance.pins())
            .map(|pin| pin.terminal())
            .find(|terminal| labels.contains(*terminal))
            .map(str::to_string)
    }

    /// Records a probed net: cross-probes it and pins it to the active group.
    fn probe_net(&mut self, net: &str) {
        self.probed_net = Some(net.to_string());
        self.probe_schematic_net(net);
        let active = self.highlights.active;
        self.highlights.set(active, net);
    }

    /// Number key or legend chip: activate a group and assign the probed net.
    fn assign_probe_group(&mut self, group: usize) {
        self.highlights.active = group;
        if let Some(net) = self.probed_net.clone() {
            self.highlights.assign(group, &net);
        }
    }

    /// Opens one schematic instance matched from the layout selection in
    /// the schematic canvas (the layout -> schematic cross-reference
    /// button): switches the active canvas, selects the instance together
    /// with every one of its pins (the existing selection tokens paint
    /// both), and cross-probes the instance so the schematic
    /// instance/wires and the matching layout shapes take the cross-probe
    /// highlight. Highlight groups and the probed net are left untouched,
    /// so XL flight lines keep following the probed net exactly as before.
    /// A no-op when no schematic is open.
    fn open_layout_match_in_schematic(&mut self, instance: &str) {
        let Some(pin_indices) = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.scene.instance(instance))
            .map(|placed| {
                placed
                    .pins()
                    .iter()
                    .map(ScenePin::index)
                    .collect::<Vec<_>>()
            })
        else {
            return;
        };
        self.active_canvas = ActiveCanvas::Schematic;
        self.selection = None;
        self.last_error = None;
        if let Some(canvas) = self.schematic.as_mut() {
            canvas.selected_label = None;
            canvas.select_only(instance);
            canvas.selected_pins = pin_indices
                .into_iter()
                .map(|index| (instance.to_string(), index))
                .collect();
        }
        self.probe_schematic_instance(instance);
    }

    /// Cross-probes a selected layout shape (its hierarchy labels).
    fn probe_layout_shape(&mut self, key: &ShapeKey) {
        let Some(labels) = self
            .layout
            .as_ref()
            .and_then(|canvas| canvas.scene.shape(key))
            .map(crate::cross_probe::shape_labels)
        else {
            return;
        };
        self.set_cross_probe(ProbeSource::Layout, labels);
    }

    /// Creates the layout editing form on first render.
    fn ensure_layout_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self
            .layout
            .as_mut()
            .and_then(|canvas| canvas.session.as_mut())
        else {
            return;
        };
        if session.form.is_none() {
            session.form = Some(LayoutForm {
                layer: cx.new(|cx| InputState::new(window, cx)),
                datatype: cx.new(|cx| InputState::new(window, cx)),
                x: cx.new(|cx| InputState::new(window, cx)),
                y: cx.new(|cx| InputState::new(window, cx)),
                width: cx.new(|cx| InputState::new(window, cx)),
                height: cx.new(|cx| InputState::new(window, cx)),
                dx: cx.new(|cx| InputState::new(window, cx)),
                dy: cx.new(|cx| InputState::new(window, cx)),
                path_width: cx.new(|cx| InputState::new(window, cx)),
                pcell_w: cx.new(|cx| InputState::new(window, cx)),
                pcell_l: cx.new(|cx| InputState::new(window, cx)),
                pcell_fingers: cx.new(|cx| InputState::new(window, cx)),
                pcell_segments: cx.new(|cx| InputState::new(window, cx)),
            });
        }
    }

    fn layout_form(&self) -> Option<&LayoutForm> {
        self.layout.as_ref()?.session.as_ref()?.form.as_ref()
    }

    /// Reads the add-rectangle form and applies it to the top cell.
    fn apply_add_rect_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((texts, states)) = self.layout_form().map(|form| {
            (
                [
                    form.layer.read(cx).value().to_string(),
                    form.datatype.read(cx).value().to_string(),
                    form.x.read(cx).value().to_string(),
                    form.y.read(cx).value().to_string(),
                    form.width.read(cx).value().to_string(),
                    form.height.read(cx).value().to_string(),
                ],
                [
                    form.layer.clone(),
                    form.datatype.clone(),
                    form.x.clone(),
                    form.y.clone(),
                    form.width.clone(),
                    form.height.clone(),
                ],
            )
        }) else {
            return;
        };
        let [layer, datatype, x, y, width, height] = texts;
        let outcome = (|| -> Result<(), String> {
            let active = self.layout.as_ref().and_then(|canvas| canvas.active_layer);
            let layer = resolve_layer("layer", &layer, active.map(|value| value.0))?;
            let datatype = resolve_layer("datatype", &datatype, active.map(|value| value.1))?;
            let x = parse_i64("x", &x)?;
            let y = parse_i64("y", &y)?;
            let width = parse_i64("w", &width)?;
            let height = parse_i64("h", &height)?;
            let max_x = x.checked_add(width).ok_or("x + w overflows i64")?;
            let max_y = y.checked_add(height).ok_or("y + h overflows i64")?;
            let rect = LayoutRect::new(x, y, max_x, max_y).map_err(|error| error.to_string())?;
            let cell = self
                .layout
                .as_ref()
                .and_then(|canvas| canvas.session.as_ref())
                .map(|session| session.layout.top.clone())
                .ok_or("no editable layout is open")?;
            self.commit_layout_operation(LayoutOperation::AddShape {
                cell,
                shape: LayoutShape {
                    layer,
                    datatype,
                    geometry: Geometry::Rectangle(rect),
                },
            })
        })();
        if outcome.is_ok() {
            for state in states {
                state.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
    }

    /// Whether the layout canvas is in Draw mode.
    fn layout_draw_active(&self) -> bool {
        self.layout
            .as_ref()
            .is_some_and(|canvas| canvas.mode == CanvasMode::Draw)
    }

    /// Whether a draw gesture (rectangle drag or collected points) is live.
    fn draw_in_progress(&self) -> bool {
        self.layout
            .as_ref()
            .is_some_and(|canvas| canvas.draw_drag.is_some() || !canvas.draw_points.is_empty())
    }

    /// Whether Enter should finish the collected path/polygon points.
    fn draw_points_finishable(&self) -> bool {
        self.layout.as_ref().is_some_and(|canvas| {
            canvas.mode == CanvasMode::Draw
                && canvas.draw_tool.collects_points()
                && !canvas.draw_points.is_empty()
        })
    }

    /// Cancels any in-progress draw gesture without committing.
    fn cancel_draw_gesture(&mut self) {
        if let Some(canvas) = self.layout.as_mut() {
            canvas.draw_drag = None;
            canvas.draw_points.clear();
            canvas.draw_cursor = None;
        }
    }

    /// Switches the layout Draw sub-tool, cancelling its gesture.
    fn set_draw_tool(&mut self, tool: DrawTool) {
        self.cancel_draw_gesture();
        self.last_error = None;
        if let Some(canvas) = self.layout.as_mut() {
            canvas.draw_tool = tool;
        }
    }

    /// Enters Draw mode on the layout canvas, making it the active canvas
    /// when one is open (Draw creates layout shapes, never schematic ones).
    fn enter_draw_mode(&mut self) {
        if self.layout.is_some() {
            self.active_canvas = ActiveCanvas::Layout;
        }
        self.set_mode(CanvasMode::Draw);
    }

    /// Whether the layout canvas is in Place mode.
    fn layout_place_active(&self) -> bool {
        self.layout
            .as_ref()
            .is_some_and(|canvas| canvas.mode == CanvasMode::Place)
    }

    /// Whether a PCell placement is armed on the layout canvas.
    fn pcell_is_armed(&self) -> bool {
        self.layout
            .as_ref()
            .is_some_and(|canvas| canvas.mode == CanvasMode::Place && canvas.pcell.is_some())
    }

    /// Cancels PCell arming (the ghost preview cursor goes with it).
    fn disarm_pcell(&mut self) {
        if let Some(canvas) = self.layout.as_mut() {
            canvas.pcell = None;
            canvas.pcell_cursor = None;
        }
    }

    /// Enters Place mode on the layout canvas, making it the active canvas
    /// when one is open. Arming a PCell in the palette is what makes the
    /// next click place something; the mode alone places nothing.
    fn enter_place_mode(&mut self) {
        if self.layout.is_some() {
            self.active_canvas = ActiveCanvas::Layout;
        }
        self.set_mode(CanvasMode::Place);
    }

    /// Arms `choice` for placement: the layout canvas becomes active, Place
    /// mode is entered, and the next snapped click places the generated
    /// cell. Selecting another palette cell re-arms with that cell.
    fn arm_pcell(&mut self, choice: PcellChoice) {
        self.active_canvas = ActiveCanvas::Layout;
        if let Some(canvas) = self.layout.as_mut() {
            canvas.pcell = Some(choice);
            canvas.pcell_cursor = None;
        }
        self.set_mode(CanvasMode::Place);
    }

    /// Parameter map for `choice` from the PCell form fields.
    ///
    /// Only the parameters in [`PcellChoice::parameters`] are sent; an empty
    /// field falls back to that cell's documented default, while any typed
    /// text goes to the PCell ABI unchanged so malformed values surface the
    /// cell's own parameter error.
    fn pcell_parameters(
        &self,
        choice: PcellChoice,
        cx: &mut Context<Self>,
    ) -> BTreeMap<String, String> {
        pcell_parameter_map(self.layout_form(), choice, cx)
    }

    /// Places the armed PCell at the snapped `origin` (database units).
    ///
    /// The cell is generated through [`PcellCache::evaluate`] and merged by
    /// [`crate::layout_edit::insert_pcell`] as one
    /// [`LayoutOperation::InsertPcell`] committed through
    /// [`Self::commit_layout_operation`]: exactly one revision on success,
    /// and nothing on disk or in memory (revision included) on a PCell
    /// parameter error or a named cell-instance collision. The PCell stays
    /// armed afterwards, so a repeat click reports the collision.
    fn place_pcell_at(&mut self, origin: (i64, i64), cx: &mut Context<Self>) -> Result<(), String> {
        let Some(choice) = self.layout.as_ref().and_then(|canvas| canvas.pcell) else {
            let message = "no PCell is armed; select one in the PCell palette first".to_string();
            self.last_error = Some(message.clone());
            return Err(message);
        };
        let parameters = self.pcell_parameters(choice, cx);
        let outcome = (|| -> Result<(Layout, String), String> {
            let registry = builtin_pcell_registry()?;
            let session = self
                .layout
                .as_mut()
                .and_then(|canvas| canvas.session.as_mut())
                .ok_or_else(|| "no editable layout is open".to_string())?;
            let cell = registry.get(choice.name()).ok_or_else(|| {
                format!(
                    "unknown PCell '{}'; known PCells: {}",
                    choice.name(),
                    registry.names().join(", ")
                )
            })?;
            let (fragment, _cache_hit) = session
                .pcell_cache
                .evaluate(cell, &parameters)
                .map_err(|error| error.to_string())?;
            let instance_name = next_pcell_instance_name(&session.layout, choice);
            Ok((fragment, instance_name))
        })();
        let (fragment, instance_name) = match outcome {
            Ok(pair) => pair,
            Err(message) => {
                self.last_error = Some(message.clone());
                return Err(message);
            }
        };
        self.commit_layout_operation(LayoutOperation::InsertPcell {
            fragment,
            instance_name: instance_name.clone(),
            origin,
        })?;
        if let Some(canvas) = self.layout.as_mut() {
            canvas.selected = Some(LayoutSelection::Instance(vec![instance_name]));
            canvas.secondary.clear();
        }
        Ok(())
    }

    /// Press handling for Place mode: one snapped click places the armed
    /// PCell. An unarmed click only explains what to select.
    fn begin_layout_pcell(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        if click_count >= 2 {
            return;
        }
        let Some(snapped) = self.layout_dbu_at(position) else {
            return;
        };
        if let Some(canvas) = self.layout.as_mut() {
            canvas.pcell_cursor = Some(snapped);
        }
        if let Err(message) = self.place_pcell_at(snapped, cx) {
            self.last_error = Some(message);
        }
    }

    /// Pointer-move tracking while a PCell is armed; reports whether the
    /// snapped cursor (and with it the ghost preview) changed.
    fn update_layout_pcell(&mut self, position: gpui_kit::Point<gpui_kit::Pixels>) -> bool {
        let Some(snapped) = self.layout_dbu_at(position) else {
            return false;
        };
        let Some(canvas) = self.layout.as_mut() else {
            return false;
        };
        if canvas.pcell_cursor == Some(snapped) {
            return false;
        }
        canvas.pcell_cursor = Some(snapped);
        true
    }

    /// Layout-canvas-local pixel position of a window point, when the
    /// point lies inside the layout canvas.
    fn layout_local_px(&self, position: gpui_kit::Point<gpui_kit::Pixels>) -> Option<(f32, f32)> {
        let canvas = self.layout.as_ref()?;
        let local = self.canvas_local(position);
        let x = local.0 - self.layout_canvas_left();
        let y = local.1;
        if x < 0.0 || y < 0.0 || x > canvas.viewport.width || y > canvas.viewport.height {
            return None;
        }
        Some((x, y))
    }

    /// Snapped database-unit position of a window point on the layout
    /// canvas (snap step [`ds::draw::SNAP_DBU`]).
    fn layout_dbu_at(&self, position: gpui_kit::Point<gpui_kit::Pixels>) -> Option<(i64, i64)> {
        let px = self.layout_local_px(position)?;
        let viewport = self.layout.as_ref()?.viewport;
        Some((
            snap_dbu(
                ((px.0 - viewport.offset_x) / viewport.scale).round() as i64,
                ds::draw::SNAP_DBU,
            ),
            snap_dbu(
                ((px.1 - viewport.offset_y) / viewport.scale).round() as i64,
                ds::draw::SNAP_DBU,
            ),
        ))
    }

    /// Layer/datatype for drawn geometry: the typed form fields win, and
    /// an empty field falls back to the layer picked in the palette (LSW).
    fn draw_layer_datatype(&self, cx: &mut Context<Self>) -> Result<(u16, u16), String> {
        let (layer_text, datatype_text) = self
            .layout_form()
            .map(|form| {
                (
                    form.layer.read(cx).value().to_string(),
                    form.datatype.read(cx).value().to_string(),
                )
            })
            .unwrap_or_default();
        let active = self.layout.as_ref().and_then(|canvas| canvas.active_layer);
        Ok((
            resolve_layer("layer", &layer_text, active.map(|value| value.0))?,
            resolve_layer("datatype", &datatype_text, active.map(|value| value.1))?,
        ))
    }

    /// Path width for drawn geometry: the typed field, else the documented
    /// default in [`ds::draw::DEFAULT_PATH_WIDTH_DBU`].
    fn draw_path_width(&self, cx: &mut Context<Self>) -> Result<i64, String> {
        let text = self
            .layout_form()
            .map(|form| form.path_width.read(cx).value().to_string())
            .unwrap_or_default();
        if text.trim().is_empty() {
            return Ok(ds::draw::DEFAULT_PATH_WIDTH_DBU);
        }
        let width = parse_i64("path width", &text)?;
        if width < 0 {
            return Err(format!("path width must be non-negative, found {width}"));
        }
        Ok(width)
    }

    /// Builds one drawn shape (resolving its layer) and commits it as a
    /// single [`LayoutOperation::AddShape`] through the revision-checked
    /// store: exactly one revision per committed shape, and a rejected or
    /// stale edit leaves memory and disk untouched with the error shown.
    fn commit_drawn_shape<F>(&mut self, cx: &mut Context<Self>, make: F) -> Result<(), String>
    where
        F: FnOnce(u16, u16) -> Result<LayoutShape, icstudio_project::LayoutError>,
    {
        let outcome = (|| -> Result<(), String> {
            let (layer, datatype) = self.draw_layer_datatype(cx)?;
            let shape = make(layer, datatype).map_err(|error| error.to_string())?;
            let cell = self
                .layout
                .as_ref()
                .and_then(|canvas| canvas.session.as_ref())
                .map(|session| session.layout.top.clone())
                .ok_or("no editable layout is open")?;
            self.commit_layout_operation(LayoutOperation::AddShape { cell, shape })
        })();
        if let Err(message) = &outcome {
            self.last_error = Some(message.clone());
        }
        outcome
    }

    /// Press handling for Draw mode on the layout canvas.
    fn begin_layout_draw(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(local_px) = self.layout_local_px(position) else {
            return;
        };
        let Some(snapped) = self.layout_dbu_at(position) else {
            return;
        };
        let Some(tool) = self.layout.as_ref().map(|canvas| canvas.draw_tool) else {
            return;
        };
        match tool {
            DrawTool::Rectangle => {
                if click_count >= 2 {
                    return;
                }
                let Some(canvas) = self.layout.as_mut() else {
                    return;
                };
                // A rectangle starts on empty canvas only: a press on a
                // visible shape never begins a draw drag.
                let on_shape = canvas
                    .scene
                    .hit_test(local_px.0, local_px.1)
                    .is_some_and(|shape| {
                        !canvas
                            .hidden_layers
                            .contains(&(shape.layer(), shape.datatype()))
                    });
                if on_shape {
                    return;
                }
                canvas.draw_drag = Some(DrawRectDrag {
                    start: snapped,
                    current: snapped,
                });
                canvas.draw_cursor = Some(snapped);
            }
            DrawTool::Path | DrawTool::Polygon => {
                // The second press of a double-click finishes the shape
                // instead of appending a duplicate final vertex.
                if click_count >= 2 {
                    self.finish_draw_points(cx);
                    return;
                }
                if let Some(canvas) = self.layout.as_mut() {
                    if canvas.draw_points.last() != Some(&snapped) {
                        canvas.draw_points.push(snapped);
                    }
                    canvas.draw_cursor = Some(snapped);
                }
            }
            DrawTool::Via => {
                let _ = self.commit_drawn_shape(cx, |layer, datatype| {
                    via_shape(layer, datatype, snapped, ds::draw::VIA_SIZE_DBU)
                });
            }
        }
    }

    /// Pointer-move tracking for Draw mode; reports whether the preview
    /// changed (so the caller can repaint).
    fn update_layout_draw(&mut self, position: gpui_kit::Point<gpui_kit::Pixels>) -> bool {
        let Some(snapped) = self.layout_dbu_at(position) else {
            return false;
        };
        let Some(canvas) = self.layout.as_mut() else {
            return false;
        };
        match canvas.draw_tool {
            DrawTool::Rectangle => {
                let changed = match canvas.draw_drag.as_mut() {
                    Some(drag) if drag.current != snapped => {
                        drag.current = snapped;
                        true
                    }
                    _ => false,
                };
                if changed {
                    canvas.draw_cursor = Some(snapped);
                }
                changed
            }
            tool if tool.collects_points() => {
                if canvas.draw_points.is_empty() || canvas.draw_cursor == Some(snapped) {
                    return false;
                }
                canvas.draw_cursor = Some(snapped);
                true
            }
            _ => false,
        }
    }

    /// Release handling for the rectangle drag: a moved drag commits one
    /// rectangle; a press released without (snapped) movement commits
    /// nothing.
    fn finish_layout_draw_drag(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.update_layout_draw(position);
        let Some(drag) = self
            .layout
            .as_mut()
            .and_then(|canvas| canvas.draw_drag.take())
        else {
            return;
        };
        let (min_x, min_y, max_x, max_y) = drag.bounds();
        if max_x == min_x || max_y == min_y {
            return;
        }
        let _ = self.commit_drawn_shape(cx, |layer, datatype| {
            rectangle_shape(layer, datatype, (min_x, min_y), (max_x, max_y))
        });
    }

    /// Finishes the collected path/polygon points. A validation failure
    /// (too few points, a bad width) shows the error and keeps the points
    /// so the gesture can be corrected or cancelled with Esc.
    fn finish_draw_points(&mut self, cx: &mut Context<Self>) {
        let Some(tool) = self.layout.as_ref().map(|canvas| canvas.draw_tool) else {
            return;
        };
        let points = self
            .layout
            .as_ref()
            .map(|canvas| canvas.draw_points.clone())
            .unwrap_or_default();
        let outcome = match tool {
            DrawTool::Path => {
                if points.len() < 2 {
                    self.last_error = Some(format!(
                        "path needs at least 2 points, found {}",
                        points.len()
                    ));
                    return;
                }
                match self.draw_path_width(cx) {
                    Ok(width) => self.commit_drawn_shape(cx, |layer, datatype| {
                        path_shape(layer, datatype, &points, width)
                    }),
                    Err(message) => {
                        self.last_error = Some(message);
                        return;
                    }
                }
            }
            DrawTool::Polygon => self.commit_drawn_shape(cx, |layer, datatype| {
                polygon_shape(layer, datatype, &points)
            }),
            _ => return,
        };
        if outcome.is_ok()
            && let Some(canvas) = self.layout.as_mut()
        {
            canvas.draw_points.clear();
            canvas.draw_cursor = None;
        }
    }

    /// Reads the move form and translates the selected shape.
    fn apply_move_form(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.selected_shape_key() else {
            self.last_error = Some("no shape selected".to_string());
            return;
        };
        let Some((dx, dy)) = self.layout_form().map(|form| {
            (
                form.dx.read(cx).value().to_string(),
                form.dy.read(cx).value().to_string(),
            )
        }) else {
            return;
        };
        let outcome = (|| -> Result<(), String> {
            let dx = parse_i64("dx", &dx)?;
            let dy = parse_i64("dy", &dy)?;
            self.commit_layout_operation(LayoutOperation::MoveShape {
                instance_path: key.instance_path().to_vec(),
                shape_index: key.shape_index(),
                dx,
                dy,
            })
        })();
        if let Err(message) = outcome {
            self.last_error = Some(message);
        }
    }

    /// Removes the selected shape through the revision-checked store.
    fn remove_selected_shape(&mut self) {
        let Some(key) = self.selected_shape_key() else {
            self.last_error = Some("no shape selected".to_string());
            return;
        };
        let _ = self.commit_layout_operation(LayoutOperation::RemoveShape {
            instance_path: key.instance_path().to_vec(),
            shape_index: key.shape_index(),
        });
    }

    /// Selected rectangle for a stretch/chop/merge action: its key, the
    /// name of the cell defining it, and its rectangle.
    ///
    /// The error names why the action is unavailable (no selection, no
    /// editable layout, or a non-rectangle selection), so the inspector
    /// can show it verbatim and no commit is attempted.
    fn selected_rectangle_for_shape_op(&self) -> Result<(ShapeKey, String, LayoutRect), String> {
        let key = self.selected_shape_key().ok_or_else(|| {
            "no shape selected: stretch/chop/merge requires a selected rectangle shape".to_string()
        })?;
        let layout = self
            .layout
            .as_ref()
            .and_then(|canvas| canvas.session.as_ref())
            .map(|session| &session.layout)
            .ok_or_else(|| "no editable layout is open".to_string())?;
        let cell = crate::layout_edit::cell_name_at(layout, key.instance_path())
            .ok_or_else(|| format!("owning cell of shape {} does not exist", key.shape_index()))?;
        let shape = crate::layout_edit::shape_at(layout, &key)
            .ok_or_else(|| format!("selected shape {} no longer exists", key.shape_index()))?;
        let rect = rectangle_of(&shape.geometry).ok_or_else(|| {
            format!(
                "stretch/chop/merge unavailable: selected {} shape is not a rectangle",
                crate::layout_edit::geometry_kind(&shape.geometry)
            )
        })?;
        Ok((key, cell, rect))
    }

    /// Stretches the selected rectangle's `edge` by `delta` (already
    /// grid-snapped by the caller) through the revision-checked store:
    /// exactly one revision on success; a rejected stretch (a degenerate
    /// result, say) leaves memory and disk untouched and shows the error.
    fn stretch_selected_shape(&mut self, edge: StretchEdge, delta: i64) -> Result<(), String> {
        let (key, cell, _rect) = match self.selected_rectangle_for_shape_op() {
            Ok(selected) => selected,
            Err(message) => {
                self.last_error = Some(message.clone());
                return Err(message);
            }
        };
        self.commit_layout_operation(LayoutOperation::StretchShape {
            cell,
            index: key.shape_index(),
            edge,
            delta,
        })
    }

    /// Chops the selected rectangle along `axis` at its grid-snapped
    /// centre through the revision-checked store: exactly one revision
    /// on success, and an error with no change when the snapped centre
    /// does not lie strictly inside the rectangle.
    fn chop_selected_shape(&mut self, axis: ChopAxis) -> Result<(), String> {
        let (key, cell, rect) = match self.selected_rectangle_for_shape_op() {
            Ok(selected) => selected,
            Err(message) => {
                self.last_error = Some(message.clone());
                return Err(message);
            }
        };
        let at = snap_point(rectangle_center(&rect), ds::draw::SNAP_DBU);
        self.commit_layout_operation(LayoutOperation::ChopShape {
            cell,
            index: key.shape_index(),
            axis,
            at,
        })
    }

    /// Merges the selected rectangle with the first touching rectangle in
    /// its cell (in shape order) through the revision-checked store:
    /// exactly one revision on success. With no touching neighbour, or a
    /// neighbour whose union is not a rectangle, nothing is committed and
    /// the error is shown. On success the selection follows the union to
    /// the lower of the two merged indices.
    fn merge_selected_shape(&mut self) -> Result<(), String> {
        let (key, cell, _rect) = match self.selected_rectangle_for_shape_op() {
            Ok(selected) => selected,
            Err(message) => {
                self.last_error = Some(message.clone());
                return Err(message);
            }
        };
        let second = {
            let layout = self
                .layout
                .as_ref()
                .and_then(|canvas| canvas.session.as_ref())
                .map(|session| &session.layout);
            layout.and_then(|layout| first_touching_neighbor(layout, &cell, key.shape_index()))
        };
        let Some(second) = second else {
            let message = format!(
                "cannot merge shape {} in cell '{cell}': no touching rectangle neighbor",
                key.shape_index()
            );
            self.last_error = Some(message.clone());
            return Err(message);
        };
        let union_key = ShapeKey::new(key.instance_path().to_vec(), key.shape_index().min(second));
        self.commit_layout_operation(LayoutOperation::MergeShapes {
            cell,
            first: key.shape_index(),
            second,
        })?;
        if let Some(canvas) = self.layout.as_mut() {
            canvas.selected = Some(LayoutSelection::Shape(union_key.clone()));
            canvas.secondary.clear();
        }
        self.probe_layout_shape(&union_key);
        Ok(())
    }

    /// Selected instance occurrence for a transform edit: the defining
    /// cell, the instance name inside it, and its current transform.
    ///
    /// The occurrence path holds instance names from the top cell; all but
    /// the last element resolve to the defining cell and the last element
    /// is the instance name (see
    /// [`LayoutOperation::SetInstanceTransform`]). The error names why
    /// the edit is unavailable, so the inspector can show it verbatim and
    /// no commit is attempted.
    fn selected_instance_for_transform_op(
        &self,
    ) -> Result<(String, String, LayoutTransform), String> {
        let path = match self
            .layout
            .as_ref()
            .and_then(|canvas| canvas.selected.as_ref())
        {
            Some(LayoutSelection::Instance(path)) => path.clone(),
            _ => {
                return Err(
                    "no instance selected: rotate/mirror requires a selected instance occurrence"
                        .to_string(),
                );
            }
        };
        let layout = self
            .layout
            .as_ref()
            .and_then(|canvas| canvas.session.as_ref())
            .map(|session| &session.layout)
            .ok_or_else(|| "no editable layout is open".to_string())?;
        let instance = path.last().cloned().ok_or_else(|| {
            "no instance selected: rotate/mirror requires a selected instance occurrence"
                .to_string()
        })?;
        let cell =
            crate::layout_edit::cell_name_at(layout, &path[..path.len() - 1]).ok_or_else(|| {
                format!(
                    "defining cell of instance '{}' does not exist",
                    path.join("/")
                )
            })?;
        let current = instance_transform(layout, &cell, &instance).ok_or_else(|| {
            format!("selected instance '{instance}' in cell '{cell}' no longer exists")
        })?;
        Ok((cell, instance, current))
    }

    /// Rotates the selected instance occurrence by +90 degrees through the
    /// revision-checked store: exactly one revision on success (the UI
    /// computes the next absolute transform, the operation sets it), and
    /// an error with no change when no instance is selected or the store
    /// rejects the commit.
    fn rotate_selected_instance(&mut self) -> Result<(), String> {
        let (cell, instance, current) = match self.selected_instance_for_transform_op() {
            Ok(selected) => selected,
            Err(message) => {
                self.last_error = Some(message.clone());
                return Err(message);
            }
        };
        self.commit_layout_operation(LayoutOperation::SetInstanceTransform {
            cell,
            instance,
            transform: rotated_transform(current),
        })
    }

    /// Mirrors the selected instance occurrence (toggles the GDS
    /// `STRANS` mirror bit, angle preserved: `R0 <-> MX`) through the
    /// revision-checked store: exactly one revision on success, and an
    /// error with no change when no instance is selected or the store
    /// rejects the commit.
    fn mirror_selected_instance(&mut self) -> Result<(), String> {
        let (cell, instance, current) = match self.selected_instance_for_transform_op() {
            Ok(selected) => selected,
            Err(message) => {
                self.last_error = Some(message.clone());
                return Err(message);
            }
        };
        self.commit_layout_operation(LayoutOperation::SetInstanceTransform {
            cell,
            instance,
            transform: mirrored_transform(current),
        })
    }

    /// Adds an instance through the semantic patch path and saves it.
    pub fn add_instance(&mut self, instance: Instance) -> Result<(), SchematicError> {
        self.apply_patch(vec![PatchOp::AddInstance(instance)])
    }

    /// Removes an instance through the semantic patch path and saves it.
    pub fn remove_instance(&mut self, name: &str) -> Result<(), SchematicError> {
        let operation = PatchOp::remove_instance(name)?;
        self.apply_patch(vec![operation])
    }

    /// Sets or replaces one instance parameter and saves it.
    pub fn set_instance_parameter(
        &mut self,
        instance: &str,
        key: &str,
        value: &str,
    ) -> Result<(), SchematicError> {
        let operation = PatchOp::set_instance_parameter(instance, key, value)?;
        self.apply_patch(vec![operation])
    }

    /// Removes one instance parameter and saves it.
    ///
    /// The schematic patch vocabulary has no remove-instance-parameter
    /// operation, so this is one atomic patch: remove the instance, then add
    /// it back without the parameter. Both operations succeed or neither does.
    pub fn remove_instance_parameter(
        &mut self,
        instance: &str,
        key: &str,
    ) -> Result<(), SchematicError> {
        let Some(current) = self.schematic_in_session().cloned() else {
            return Err(record_error(&mut self.last_error, no_schematic()));
        };
        let target = current.instances().get(instance).ok_or_else(|| {
            SchematicError(format!(
                "instance '{instance}' does not exist in schematic '{}'",
                current.name()
            ))
        })?;
        let mut parameters = target.parameters().clone();
        if parameters.remove(key).is_none() {
            return Err(record_error(
                &mut self.last_error,
                SchematicError(format!(
                    "parameter '{key}' does not exist on instance '{instance}'"
                )),
            ));
        }
        let rebuilt = Instance::from_parts(
            target.name(),
            target.master().clone(),
            target.terminals().to_vec(),
            target.model_or_value(),
            parameters,
        )?;
        self.apply_patch(vec![
            PatchOp::remove_instance(instance)?,
            PatchOp::AddInstance(rebuilt),
        ])
    }

    /// Applies a semantic patch and commits it with the expected revision.
    ///
    /// The in-memory schematic, revision and scene only change after the
    /// store accepted the save; a failed patch or stale revision leaves both
    /// memory and disk untouched and records the error for the inspector.
    fn apply_patch(&mut self, operations: Vec<PatchOp>) -> Result<(), SchematicError> {
        let previous = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.session.as_ref())
            .map(|session| session.schematic.clone());
        let outcome = match self
            .schematic
            .as_mut()
            .and_then(|canvas| canvas.session.as_mut())
        {
            Some(session) => SchematicPatch::new(operations)
                .apply(&session.schematic)
                .and_then(|next| SchematicStore::save(&session.root, session.revision, &next)),
            None => Err(no_schematic()),
        };
        match outcome {
            Ok(saved) => {
                if let Some(previous) = previous {
                    self.schematic_undo.push(previous);
                    self.schematic_redo.clear();
                }
                self.adopt_schematic_state(saved);
                Ok(())
            }
            Err(error) => {
                self.last_error = Some(error.to_string());
                Err(error)
            }
        }
    }

    /// Adopts a schematic the store accepted: memory, scene, and selection.
    fn adopt_schematic_state(&mut self, saved: Schematic) {
        let mut warning = None;
        if let Some(canvas) = self.schematic.as_mut() {
            // Label indices refer to the pre-patch scene; a commit
            // re-selects explicitly where wanted (label editor commit).
            canvas.selected_label = None;
            // IR > sidecar > grid: sidecar placements survive a save for
            // instances the IR has not placed, and IR positions (for
            // example a Move-mode nudge) are never shadowed by a stale
            // sidecar entry.
            canvas.scene = SchematicScene::layout_with_positions(&saved, &canvas.placements);
            warning = canvas.scene.warnings().first().cloned();
            // A removed or renamed instance must not stay selected.
            canvas
                .selected
                .retain(|name| canvas.scene.instance(name).is_some());
            canvas.selected_pins.retain(|pin| {
                canvas
                    .scene
                    .instance(&pin.0)
                    .is_some_and(|instance| pin.1 < instance.pins().len())
            });
            if let Some(session) = canvas.session.as_mut() {
                session.revision = saved.revision();
                session.schematic = saved;
            }
        }
        self.last_error = warning;
    }

    fn schematic_in_session(&self) -> Option<&Schematic> {
        self.schematic
            .as_ref()?
            .session
            .as_ref()
            .map(|session| &session.schematic)
    }

    /// The single selected instance, when exactly one is selected.
    fn selected_instance_name(&self) -> Option<String> {
        self.schematic.as_ref()?.selected_one().map(str::to_string)
    }

    /// Every selected schematic instance, in deterministic name order.
    fn selected_instance_names(&self) -> Vec<String> {
        self.schematic
            .as_ref()
            .map(|canvas| canvas.selected.iter().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// Runs the opened schematic with a fixed operating-point analysis.
    ///
    /// The workbench uses the shared defaults (structural `sky130_style`,
    /// compact `open_demo_level1`) and does not persist the result set: the
    /// summary lives in the canvas for the inspector and pin annotations. The
    /// run id is still the deterministic shared identity, so it matches what
    /// the CLI and MCP gateway would report for the same request.
    fn simulate_open_schematic(&mut self) {
        let Some(session) = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.session.as_ref())
        else {
            self.last_error = Some("no editable schematic is open".to_string());
            return;
        };
        let root = session.root.clone();
        let request = SimulationRequest::op(&session.name);
        match icstudio_spice::run_simulation(&root, &request) {
            Ok(summary) => {
                let voltages: BTreeMap<String, f64> =
                    summary.node_voltages().iter().cloned().collect();
                if let Some(canvas) = self.schematic.as_mut() {
                    canvas.scene = canvas.scene.with_net_voltages(&voltages);
                    canvas.simulation = Some(summary);
                }
                self.last_error = None;
            }
            Err(error) => {
                self.last_error = Some(error.message().to_string());
            }
        }
    }

    /// Creates the editing form on first render; an [`InputState`] needs a window.
    fn ensure_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self
            .schematic
            .as_mut()
            .and_then(|canvas| canvas.session.as_mut())
        else {
            return;
        };
        if session.form.is_none() {
            session.form = Some(SchematicForm {
                add_name: cx.new(|cx| InputState::new(window, cx)),
                add_master: cx.new(|cx| InputState::new(window, cx)),
                add_terminals: cx.new(|cx| InputState::new(window, cx)),
                add_model: cx.new(|cx| InputState::new(window, cx)),
                parameter_key: cx.new(|cx| InputState::new(window, cx)),
                parameter_value: cx.new(|cx| InputState::new(window, cx)),
            });
        }
    }

    fn form(&self) -> Option<&SchematicForm> {
        self.schematic.as_ref()?.session.as_ref()?.form.as_ref()
    }

    fn apply_add_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.form() else {
            return;
        };
        let name = form.add_name.read(cx).value().to_string();
        let master_text = form.add_master.read(cx).value().to_string();
        let terminals_text = form.add_terminals.read(cx).value().to_string();
        let model_text = form.add_model.read(cx).value().to_string();
        let (name_state, master_state, terminals_state, model_state) = (
            form.add_name.clone(),
            form.add_master.clone(),
            form.add_terminals.clone(),
            form.add_model.clone(),
        );

        let outcome = (|| {
            let master = Master::parse(master_text.trim())?;
            let terminals = terminals_text
                .split(',')
                .map(str::trim)
                .filter(|terminal| !terminal.is_empty())
                .map(str::to_string)
                .collect();
            let instance = Instance::from_parts(
                name.trim(),
                master,
                terminals,
                model_text.trim(),
                BTreeMap::new(),
            )?;
            self.add_instance(instance)
        })();
        if outcome.is_ok() {
            for state in [name_state, master_state, terminals_state, model_state] {
                state.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
    }

    fn apply_parameter_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(instance) = self.selected_instance_name() else {
            self.last_error = Some("no instance selected".to_string());
            return;
        };
        let Some(form) = self.form() else {
            return;
        };
        let key = form.parameter_key.read(cx).value().to_string();
        let value = form.parameter_value.read(cx).value().to_string();
        let key_state = form.parameter_key.clone();
        let value_state = form.parameter_value.clone();
        if self
            .set_instance_parameter(&instance, key.trim(), value.trim())
            .is_ok()
        {
            for state in [key_state, value_state] {
                state.update(cx, |state, cx| state.set_value("", window, cx));
            }
        }
    }

    fn remove_parameter_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(instance) = self.selected_instance_name() else {
            self.last_error = Some("no instance selected".to_string());
            return;
        };
        let Some(form) = self.form() else {
            return;
        };
        let key = form.parameter_key.read(cx).value().to_string();
        let key_state = form.parameter_key.clone();
        if self
            .remove_instance_parameter(&instance, key.trim())
            .is_ok()
        {
            key_state.update(cx, |state, cx| state.set_value("", window, cx));
        }
    }

    fn remove_selected(&mut self) {
        let names = self.selected_instance_names();
        match names.as_slice() {
            [] => self.last_error = Some("no instance selected".to_string()),
            [name] => {
                let _ = self.remove_instance(name);
            }
            names => {
                // One atomic patch: either every selected instance is removed
                // or none is.
                let operations = names
                    .iter()
                    .map(PatchOp::remove_instance)
                    .collect::<Result<Vec<_>, _>>();
                match operations {
                    Ok(operations) => {
                        let _ = self.apply_patch(operations);
                    }
                    Err(error) => self.last_error = Some(error.to_string()),
                }
            }
        }
    }

    // --- Direct manipulation ---

    /// First free `<prefix><n>` instance name in the open schematic.
    fn next_instance_name(&self, prefix: &str) -> String {
        let existing = self.schematic_in_session();
        for index in 1.. {
            let name = format!("{prefix}{index}");
            let taken = existing.is_some_and(|schematic| schematic.instances().contains_key(&name));
            if !taken {
                return name;
            }
        }
        unreachable!("an unbounded index always finds a free name")
    }

    /// Places a palette device through the revision-checked patch path and
    /// anchors it at the last canvas position.
    ///
    /// The schematic IR stores connectivity, not coordinates, so "place here"
    /// is a view-level anchor: after the store accepts the new instance the
    /// canvas pans so the instance sits where the user last clicked.
    fn place_device(&mut self, device: DevicePalette) {
        let name = self.next_instance_name(device.prefix());
        let instance = match Instance::from_parts(
            name.as_str(),
            device.master(),
            device.terminals(&name),
            device.model(),
            BTreeMap::new(),
        ) {
            Ok(instance) => instance,
            Err(error) => {
                self.last_error = Some(error.to_string());
                return;
            }
        };
        if self.add_instance(instance).is_ok() {
            if let Some(canvas) = self.schematic.as_mut() {
                canvas.select_only(&name);
            }
            self.anchor_instance(&name);
        }
    }

    /// Pans the schematic canvas so `name` sits at the last canvas position.
    ///
    /// The stored position is canvas-local pixels, so the instance's top-left
    /// lands exactly under the last click at any zoom.
    fn anchor_instance(&mut self, name: &str) {
        let Some((local_x, local_y)) = self.last_canvas_position else {
            return;
        };
        let Some(rect) = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.scene.instance(name))
            .map(SceneInstance::rect)
        else {
            return;
        };
        self.viewport.pan_x = local_x - rect.x * self.viewport.zoom;
        self.viewport.pan_y = local_y - rect.y * self.viewport.zoom;
    }

    /// Applies a click on an instance to the selection set.
    fn select_instance(&mut self, name: &str, shift: bool) {
        self.last_error = None;
        if let Some(canvas) = self.schematic.as_mut() {
            canvas.selected_label = None;
            canvas.selected_pins.clear();
            if shift {
                canvas.toggle_selected(name);
            } else {
                canvas.select_only(name);
            }
        }
        self.probe_schematic_instance(name);
    }

    /// Select-mode click on one pin: pin-selects exactly that pin,
    /// clearing any instance or label selection. Wire and Probe mode
    /// pin clicks keep their existing meanings (see `pin_dot`); this is
    /// the Select-mode counterpart of `select_label`.
    fn select_pin(&mut self, instance: &str, index: usize) {
        self.last_error = None;
        if let Some(canvas) = self.schematic.as_mut() {
            canvas.selected_pins = vec![(instance.to_string(), index)];
            canvas.selected.clear();
            canvas.selected_label = None;
        }
    }

    /// Select-mode click on a bus glyph: pin-selects every bit pin of
    /// the glyph (in terminal order), clearing instance/label selection.
    fn select_bus_glyph(&mut self, index: usize) {
        let Some(glyph) = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.scene.bus_glyphs().get(index).cloned())
        else {
            return;
        };
        self.last_error = None;
        if let Some(canvas) = self.schematic.as_mut() {
            canvas.selected_pins = glyph
                .pin_indices()
                .iter()
                .map(|pin| (glyph.instance().to_string(), *pin))
                .collect();
            canvas.selected.clear();
            canvas.selected_label = None;
        }
    }

    /// Probe-mode click on a bus glyph: cross-probes every bit net of
    /// the glyph. No highlight group is assigned — a group names one
    /// net, so click a single bit pin or wire to pin one net instead.
    fn probe_bus_glyph(&mut self, index: usize) {
        let Some(glyph) = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.scene.bus_glyphs().get(index).cloned())
        else {
            return;
        };
        let labels: BTreeSet<String> = glyph.terminals().iter().cloned().collect();
        self.set_cross_probe(ProbeSource::Schematic, labels);
    }

    /// Click on a pin: the first sets the pending wire end, the second
    /// connects the two terminals.
    fn pin_clicked(&mut self, instance: &str, index: usize) {
        // A press-drag-release wire gesture already connected this pin on
        // mouse-up; the click gpui synthesises for that release must not
        // arm it again as a fresh click-click pending pin.
        if self.suppress_next_pin_click == Some((instance.to_string(), index)) {
            self.suppress_next_pin_click = None;
            return;
        }
        match self.pending_pin.take() {
            None => self.pending_pin = Some((instance.to_string(), index)),
            Some(first) if first == (instance.to_string(), index) => {}
            Some(first) => self.connect_pins(first, (instance.to_string(), index)),
        }
    }

    /// Whether both pins exist in the open schematic (store session or
    /// ephemeral copy) and carry empty (wire-only) terminals.
    fn both_terminals_empty(&self, from: &(String, usize), to: &(String, usize)) -> bool {
        let Some(canvas) = self.schematic.as_ref() else {
            return false;
        };
        let schematic = match canvas.session.as_ref() {
            Some(session) => &session.schematic,
            None => match canvas.ephemeral.as_ref() {
                Some(ephemeral) => ephemeral,
                None => return false,
            },
        };
        matches!(pin_net(schematic, from), Ok(net) if net.is_empty())
            && matches!(pin_net(schematic, to), Ok(net) if net.is_empty())
    }

    /// Creates a graphical IR wire between two empty terminals through
    /// one patch. No terminal is renamed; a duplicate wire fails the
    /// whole patch and is recorded. Store-backed schematics commit
    /// through the revision-checked save; ephemeral schematics apply the
    /// patch to their in-memory copy (there is no revision to check).
    fn add_wire_between(&mut self, from: &(String, usize), to: &(String, usize)) {
        let operation = (|| -> Result<PatchOp, SchematicError> {
            let from_ref = PinRef::new(from.0.clone(), from.1)?;
            let to_ref = PinRef::new(to.0.clone(), to.1)?;
            PatchOp::add_wire(Wire::new(from_ref, to_ref)?)
        })();
        let operation = match operation {
            Ok(operation) => operation,
            Err(error) => {
                self.last_error = Some(error.to_string());
                return;
            }
        };
        if self.schematic_in_session().is_some() {
            if let Err(error) = self.apply_patch(vec![operation]) {
                self.last_error = Some(error.to_string());
            }
            return;
        }
        let Some(source) = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.ephemeral.clone())
        else {
            self.last_error = Some(no_schematic().to_string());
            return;
        };
        match SchematicPatch::new(vec![operation]).apply(&source) {
            Ok(next) => {
                let scene = self
                    .schematic
                    .as_ref()
                    .map(|canvas| SchematicScene::layout_with_positions(&next, &canvas.placements));
                if let (Some(canvas), Some(scene)) = (self.schematic.as_mut(), scene) {
                    self.last_error = scene.warnings().first().cloned();
                    canvas.scene = scene;
                    canvas.ephemeral = Some(next);
                }
            }
            Err(error) => self.last_error = Some(error.to_string()),
        }
    }

    /// Connects two pins, in one of two ways.
    ///
    /// When both terminals are empty they carry no net name to merge, so
    /// the gesture creates a graphical IR `Wire` through one revision-
    /// checked patch, leaving both terminals untouched (a duplicate wire
    /// is rejected by the patch and recorded as an error). In every other
    /// case the existing merge behaviour applies unchanged: every
    /// terminal on the target pin's net is renamed to the source pin's
    /// net, so a shared net is never split, and a merge that shorts a
    /// supply to ground, ties a signal to a supply, or joins two driven
    /// nets is held for confirmation instead of applied.
    fn connect_pins(&mut self, from: (String, usize), to: (String, usize)) {
        if self.both_terminals_empty(&from, &to) {
            self.add_wire_between(&from, &to);
            return;
        }
        match self.merge_plan(&from, &to) {
            Ok(plan) => {
                if let Some(warning) = plan.warning.clone() {
                    self.pending_merge = Some(PendingMerge { from, to, warning });
                    return;
                }
                self.commit_merge(plan);
            }
            Err(message) => self.last_error = Some(message),
        }
    }

    /// Computes a net merge without touching the store: the nets, the affected
    /// instances, the atomic remove/add patch, and any safety warning.
    fn merge_plan(
        &self,
        from: &(String, usize),
        to: &(String, usize),
    ) -> Result<MergePlan, String> {
        let session = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.session.as_ref())
            .ok_or_else(|| no_schematic().to_string())?;
        let keep = pin_net(&session.schematic, from)?;
        let rename = pin_net(&session.schematic, to)?;
        if keep == rename {
            return Ok(MergePlan {
                operations: Vec::new(),
                warning: None,
            });
        }
        let warning = merge_warning(&session.schematic, &keep, &rename);
        let mut operations = Vec::new();
        for instance in session.schematic.instances().values() {
            if !instance.terminals().contains(&rename) {
                continue;
            }
            let terminals = instance
                .terminals()
                .iter()
                .map(|terminal| {
                    if *terminal == rename {
                        keep.clone()
                    } else {
                        terminal.clone()
                    }
                })
                .collect();
            let rebuilt = Instance::from_parts(
                instance.name(),
                instance.master().clone(),
                terminals,
                instance.model_or_value(),
                instance.parameters().clone(),
            )
            .map_err(|error| error.to_string())?;
            operations.push(PatchOp::remove_instance(instance.name()).map_err(|e| e.to_string())?);
            operations.push(PatchOp::AddInstance(rebuilt));
        }
        Ok(MergePlan {
            operations,
            warning,
        })
    }

    /// Applies a computed merge; a no-op merge only clears the pending state.
    fn commit_merge(&mut self, plan: MergePlan) {
        if plan.operations.is_empty() {
            self.pending_merge = None;
            return;
        }
        match self.apply_patch(plan.operations) {
            Ok(()) => self.pending_merge = None,
            Err(error) => self.last_error = Some(error.to_string()),
        }
    }

    /// Confirms the warned merge the user accepted.
    fn confirm_merge(&mut self) {
        let Some(pending) = self.pending_merge.take() else {
            return;
        };
        match self.merge_plan(&pending.from, &pending.to) {
            Ok(mut plan) => {
                plan.warning = None;
                self.commit_merge(plan);
            }
            Err(message) => self.last_error = Some(message),
        }
    }

    /// Drops the warned merge without touching the design.
    fn cancel_merge(&mut self) {
        self.pending_merge = None;
    }

    /// Delete key: the selected net label, else the selected layout
    /// shape, else every selected instance.
    fn delete_selection(&mut self) {
        if self.selected_label_index().is_some()
            && matches!(self.active_canvas(), ActiveCanvas::Schematic)
        {
            self.remove_selected_label();
        } else if self.selected_shape_key().is_some() {
            self.remove_selected_shape();
        } else {
            self.remove_selected();
        }
    }

    /// Arrow-key nudge.
    ///
    /// A selected layout shape has real geometry, so it moves through the
    /// revision-checked `MoveShape` operation. A selected schematic instance
    /// moves by one grid step: into the schematic IR (one
    /// [`SCHEMATIC_GRID`] step, revision-checked) when the schematic came
    /// from a store, or through the placement sidecar for an ephemeral
    /// schematic. Otherwise the arrows pan the canvas.
    fn nudge(&mut self, dx: i64, dy: i64) {
        if self
            .layout
            .as_ref()
            .is_some_and(|canvas| canvas.mode == CanvasMode::Move)
            && let Some(key) = self.selected_shape_key()
        {
            let step = ds::NUDGE_DBU;
            let _ = self.commit_layout_operation(LayoutOperation::MoveShape {
                instance_path: key.instance_path().to_vec(),
                shape_index: key.shape_index(),
                dx: dx * step,
                dy: dy * step,
            });
            return;
        }
        if self
            .schematic
            .as_ref()
            .is_some_and(|canvas| canvas.mode == CanvasMode::Move)
            && self.selected_instance_name().is_some()
        {
            self.move_selected_instance(dx, dy);
            return;
        }
        self.pan_by(dx as f32 * ds::zoom::PAN, dy as f32 * ds::zoom::PAN);
    }

    /// Moves the selected schematic instance by one grid step.
    ///
    /// Placement precedence is IR positions > sidecar > default grid.
    ///
    /// * Store-backed schematic (`session` present): the move is a design
    ///   edit. The next IR position (current IR position, or the current
    ///   canvas origin snapped to [`SCHEMATIC_GRID`], stepped by one grid
    ///   unit and clamped so the canvas origin stays non-negative) is
    ///   committed through a `set_position` patch and the revision-checked
    ///   store save in [`apply_patch`](Workbench::apply_patch); the
    ///   revision only advances when the store accepts the save. A stale
    ///   sidecar entry for the instance is dropped afterwards, since the
    ///   IR position now shadows it. A clamped no-op move (already at the
    ///   origin) commits nothing.
    /// * Ephemeral schematic (no session): there is no store revision to
    ///   save against, so the legacy sidecar path applies — the in-memory
    ///   placements map moves by the design-system grid step and is also
    ///   written to the sidecar file when a project root is bound. An IR
    ///   position on an ephemeral schematic still shadows the sidecar in
    ///   the scene, so the visible move only takes effect for instances
    ///   the IR has not placed.
    fn move_selected_instance(&mut self, dx: i64, dy: i64) {
        let Some(name) = self.selected_instance_name() else {
            return;
        };
        // Snapshot everything the two paths need, releasing the borrow
        // before either path commits or writes files.
        let Some(canvas) = self.schematic.as_ref() else {
            return;
        };
        let from_store = canvas.session.is_some();
        let ir_position = canvas
            .session
            .as_ref()
            .map(|session| session.schematic.position(&name))
            .unwrap_or_else(|| canvas.ephemeral.as_ref().and_then(|s| s.position(&name)));
        let canvas_origin = canvas
            .scene
            .instance(&name)
            .map(|instance| {
                let rect = instance.rect();
                ScenePoint::new(rect.x, rect.y)
            })
            .or_else(|| canvas.placements.get(&name).copied())
            .unwrap_or(ScenePoint::new(
                crate::schematic_scene::MARGIN,
                crate::schematic_scene::MARGIN,
            ));
        let ephemeral = canvas.ephemeral.clone();
        let project_root = self.project_root.clone();

        if from_store {
            let base = ir_position.unwrap_or_else(|| canvas_position_to_ir(canvas_origin));
            let next = (
                (base.0 + dx * SCHEMATIC_GRID).max(0),
                (base.1 + dy * SCHEMATIC_GRID).max(0),
            );
            if next == base {
                self.last_error = None;
                return;
            }
            let operation = match PatchOp::set_position(&name, next) {
                Ok(operation) => operation,
                Err(error) => {
                    self.last_error = Some(error.to_string());
                    return;
                }
            };
            if self.apply_patch(vec![operation]).is_ok()
                && let Some(canvas) = self.schematic.as_mut()
            {
                canvas.placements.remove(&name);
            }
            return;
        }

        let Some(source) = ephemeral else {
            return;
        };
        let current = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.placements.get(&name).copied())
            .unwrap_or(canvas_origin);
        let next = ScenePoint::new(
            (current.x + dx as f32 * metrics.grid_step).max(0.0),
            (current.y + dy as f32 * metrics.grid_step).max(0.0),
        );
        let schematic_name = source.name().to_string();
        let placements = {
            let Some(canvas) = self.schematic.as_mut() else {
                return;
            };
            canvas.placements.insert(name, next);
            canvas.scene = SchematicScene::layout_with_positions(&source, &canvas.placements);
            canvas.placements.clone()
        };
        match project_root {
            Some(root) => match crate::placement::save(&root, &schematic_name, &placements) {
                Ok(()) => self.last_error = None,
                Err(error) => self.last_error = Some(error),
            },
            None => self.last_error = None,
        }
    }

    /// The open schematic value, whether store-backed or ephemeral.
    fn schematic_source(&self) -> Option<Schematic> {
        let canvas = self.schematic.as_ref()?;
        match canvas.session.as_ref() {
            Some(session) => Some(session.schematic.clone()),
            None => canvas.ephemeral.clone(),
        }
    }

    /// Repaints the schematic scene from the committed schematic and
    /// placements, discarding any drag preview.
    fn rebuild_schematic_scene(&mut self) {
        let Some(source) = self.schematic_source() else {
            return;
        };
        if let Some(canvas) = self.schematic.as_mut() {
            canvas.scene = SchematicScene::layout_with_positions(&source, &canvas.placements);
            canvas.selected_pins.retain(|pin| {
                canvas
                    .scene
                    .instance(&pin.0)
                    .is_some_and(|instance| pin.1 < instance.pins().len())
            });
        }
    }

    /// Starts a Move-mode drag of `name` at a window position.
    fn begin_drag_move(&mut self, name: &str, position: gpui_kit::Point<gpui_kit::Pixels>) {
        let scene = self.canvas_to_scene(position);
        let Some(origin) = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.scene.instance(name))
            .map(|instance| {
                let rect = instance.rect();
                ScenePoint::new(rect.x, rect.y)
            })
        else {
            return;
        };
        self.select_instance(name, false);
        self.drag_move = Some(DragMove {
            name: name.to_string(),
            grab_offset: (scene.0 - origin.x, scene.1 - origin.y),
            original: origin,
            preview: origin,
            start_pointer: scene,
            moved: false,
        });
    }

    /// Moves the drag preview to a window position, snapped to the
    /// [`SCHEMATIC_GRID`] through the viewport mapping (so zoom is
    /// respected) and clamped so the canvas origin stays non-negative.
    fn update_drag_move(&mut self, position: gpui_kit::Point<gpui_kit::Pixels>) {
        let scene = self.canvas_to_scene(position);
        let Some(source) = self.schematic_source() else {
            return;
        };
        let Some(drag) = self.drag_move.as_mut() else {
            return;
        };
        let dx = scene.0 - drag.start_pointer.0;
        let dy = scene.1 - drag.start_pointer.1;
        if dx * dx + dy * dy > 4.0 {
            drag.moved = true;
        }
        if !drag.moved {
            return;
        }
        let candidate = ScenePoint::new(scene.0 - drag.grab_offset.0, scene.1 - drag.grab_offset.1);
        let (ir_x, ir_y) = canvas_position_to_ir(candidate);
        let preview = ScenePoint::new(
            ir_position_to_canvas((ir_x.max(0), ir_y.max(0))).x,
            ir_position_to_canvas((ir_x.max(0), ir_y.max(0))).y,
        );
        if preview == drag.preview {
            return;
        }
        drag.preview = preview;
        let name = drag.name.clone();
        let placements = self
            .schematic
            .as_ref()
            .map(|canvas| canvas.placements.clone())
            .unwrap_or_default();
        if let Some(canvas) = self.schematic.as_mut() {
            canvas.scene =
                SchematicScene::layout_with_preview(&source, &placements, Some((&name, preview)));
        }
    }

    /// Releases a Move-mode drag at a window position.
    ///
    /// A drag that never moved past the jitter threshold commits nothing
    /// (the click that follows still selects). A moved drag commits
    /// exactly one `set_position` patch through the revision-checked
    /// store for a store-backed schematic, or one placement-sidecar
    /// write for an ephemeral schematic (the same paths as the arrow
    /// nudge in [`move_selected_instance`](Workbench::move_selected_instance)).
    fn finish_drag_move(&mut self, position: gpui_kit::Point<gpui_kit::Pixels>) {
        if self.drag_move.is_none() {
            return;
        }
        self.update_drag_move(position);
        let Some(drag) = self.drag_move.take() else {
            return;
        };
        if !drag.moved {
            self.rebuild_schematic_scene();
            return;
        }
        let from_store = self
            .schematic
            .as_ref()
            .is_some_and(|canvas| canvas.session.is_some());
        if from_store {
            let target = canvas_position_to_ir(drag.preview);
            let current = self
                .schematic_source()
                .and_then(|source| source.position(&drag.name))
                .unwrap_or_else(|| canvas_position_to_ir(drag.original));
            if target == current
                && self
                    .schematic_source()
                    .and_then(|source| source.position(&drag.name))
                    .is_some()
            {
                self.rebuild_schematic_scene();
                return;
            }
            match PatchOp::set_position(&drag.name, target) {
                Ok(operation) => {
                    if self.apply_patch(vec![operation]).is_ok()
                        && let Some(canvas) = self.schematic.as_mut()
                    {
                        canvas.placements.remove(&drag.name);
                    } else {
                        self.rebuild_schematic_scene();
                    }
                }
                Err(error) => {
                    self.last_error = Some(error.to_string());
                    self.rebuild_schematic_scene();
                }
            }
            return;
        }
        // Ephemeral path: no store revision to check, so the placement
        // sidecar carries the preview, exactly as a nudge does.
        let Some(source) = self.schematic_source() else {
            return;
        };
        let schematic_name = source.name().to_string();
        let placements = {
            let Some(canvas) = self.schematic.as_mut() else {
                return;
            };
            canvas.placements.insert(drag.name.clone(), drag.preview);
            canvas.scene = SchematicScene::layout_with_positions(&source, &canvas.placements);
            canvas.placements.clone()
        };
        match self.project_root.clone() {
            Some(root) => match crate::placement::save(&root, &schematic_name, &placements) {
                Ok(()) => self.last_error = None,
                Err(error) => self.last_error = Some(error),
            },
            None => self.last_error = None,
        }
    }

    /// Cancels a Move-mode drag, repainting the committed position.
    fn cancel_drag_move(&mut self) {
        if self.drag_move.take().is_some() {
            self.rebuild_schematic_scene();
        }
    }

    /// The pin nearest a scene point, within a pin-dot radius, if any.
    fn pin_at_scene(&self, scene: (f32, f32)) -> Option<(String, usize)> {
        let canvas = self.schematic.as_ref()?;
        let mut best: Option<(String, usize)> = None;
        let mut best_distance = f32::MAX;
        for instance in canvas.scene.instances() {
            for pin in instance.pins() {
                let position = pin.position();
                let dx = position.x - scene.0;
                let dy = position.y - scene.1;
                let distance = dx * dx + dy * dy;
                if distance <= 144.0 && distance < best_distance {
                    best_distance = distance;
                    best = Some((instance.name().to_string(), pin.index()));
                }
            }
        }
        best
    }

    /// Starts a Wire-mode press-drag-release gesture from a pin.
    fn begin_wire_drag(
        &mut self,
        pin: (String, usize),
        position: gpui_kit::Point<gpui_kit::Pixels>,
    ) {
        let scene = self.canvas_to_scene(position);
        self.wire_drag = Some(WireDrag {
            from: pin,
            start: scene,
            current: scene,
        });
    }

    /// Tracks the pointer of a wire drag to a window position.
    fn update_wire_drag(&mut self, position: gpui_kit::Point<gpui_kit::Pixels>) {
        let scene = self.canvas_to_scene(position);
        if let Some(drag) = self.wire_drag.as_mut() {
            drag.current = scene;
        }
    }

    /// Releases a wire drag at a window position.
    ///
    /// A press released without moving is a plain click: nothing happens
    /// here and the click-click pin gesture proceeds unchanged. A moved
    /// drag released over another pin connects the two pins through the
    /// same paths as click-click ([`connect_pins`](Workbench::connect_pins):
    /// a graphical wire for two empty terminals, the merge flow
    /// otherwise, with a warned merge held for confirmation).
    fn finish_wire_drag(&mut self, position: gpui_kit::Point<gpui_kit::Pixels>) {
        if self.wire_drag.is_none() {
            return;
        }
        self.update_wire_drag(position);
        let Some(drag) = self.wire_drag.take() else {
            return;
        };
        let dx = drag.current.0 - drag.start.0;
        let dy = drag.current.1 - drag.start.1;
        if dx * dx + dy * dy <= 4.0 {
            return;
        }
        match self.pin_at_scene(drag.current) {
            Some(target) if target != drag.from => {
                self.suppress_next_pin_click = Some(target.clone());
                self.pending_pin = None;
                self.connect_pins(drag.from, target);
            }
            _ => {}
        }
    }

    /// Cancels a wire drag without touching the pending click-click pin.
    fn cancel_wire_drag(&mut self) {
        self.wire_drag = None;
    }

    /// Creates the inline label text field on first use.
    fn ensure_label_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.label_input.is_none() {
            self.label_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
    }

    /// Opens the inline label editor at a scene point (double-click on
    /// empty canvas), focusing its text field.
    fn open_label_edit(&mut self, scene: (f32, f32), window: &mut Window, cx: &mut Context<Self>) {
        if self.schematic_source().is_none() {
            self.last_error = Some("no schematic is open".to_string());
            return;
        }
        self.ensure_label_input(window, cx);
        if let Some(state) = self.label_input.clone() {
            state.update(cx, |state, cx| state.set_value("", window, cx));
            let focus = state.read(cx).presentation().focus_handle().clone();
            focus.focus(window, cx);
        }
        let local = self.viewport.map(scene.0, scene.1);
        self.label_edit = Some(LabelEdit {
            scene,
            local,
            ir: (
                (scene.0 - crate::schematic_scene::MARGIN).round() as i64,
                (scene.1 - crate::schematic_scene::MARGIN).round() as i64,
            ),
        });
        self.clear_selected_label();
        self.marquee = None;
    }

    /// Index into the scene labels of the selected net label, if any.
    fn selected_label_index(&self) -> Option<usize> {
        self.schematic
            .as_ref()
            .and_then(|canvas| canvas.selected_label)
    }

    /// Clears the selected net label, if any.
    fn clear_selected_label(&mut self) {
        if let Some(canvas) = self.schematic.as_mut() {
            canvas.selected_label = None;
        }
    }

    /// Cancels the inline label editor without committing anything.
    fn cancel_label_edit(&mut self) {
        self.label_edit = None;
    }

    /// Commits the inline label editor through one revision-checked
    /// `add_label` patch (or the ephemeral in-memory patch), selecting
    /// the new label. An empty text or an invalid/unused net keeps the
    /// editor open and records the error.
    fn commit_label_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.label_edit.take() else {
            return;
        };
        let text = self
            .label_input
            .as_ref()
            .map(|state| state.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let fail = |this: &mut Workbench, message: String| {
            this.last_error = Some(message);
            this.label_edit = Some(edit.clone());
        };
        if text.is_empty() {
            fail(self, "label text is empty".to_string());
            return;
        }
        let label = match NetLabel::new(text, edit.ir) {
            Ok(label) => label,
            Err(error) => {
                fail(self, error.to_string());
                return;
            }
        };
        match self.add_label(label.clone()) {
            Ok(()) => {
                if let Some(canvas) = self.schematic.as_mut() {
                    let anchor = ir_position_to_canvas(label.position);
                    canvas.selected_label = canvas.scene.labels().iter().position(|existing| {
                        existing.net() == label.net && existing.position() == anchor
                    });
                }
                if let Some(state) = self.label_input.clone() {
                    state.update(cx, |state, cx| state.set_value("", window, cx));
                }
            }
            Err(error) => {
                fail(self, error.to_string());
            }
        }
    }

    /// Adds one net label through the patch path: revision-checked store
    /// save for a store-backed schematic, in-memory patch for an
    /// ephemeral one (mirroring [`add_wire_between`](Workbench::add_wire_between)).
    fn add_label(&mut self, label: NetLabel) -> Result<(), SchematicError> {
        let operation = PatchOp::add_label(label)?;
        if self.schematic_in_session().is_some() {
            return self.apply_patch(vec![operation]);
        }
        let Some(source) = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.ephemeral.clone())
        else {
            return Err(record_error(&mut self.last_error, no_schematic()));
        };
        match SchematicPatch::new(vec![operation]).apply(&source) {
            Ok(next) => {
                let scene = self
                    .schematic
                    .as_ref()
                    .map(|canvas| SchematicScene::layout_with_positions(&next, &canvas.placements));
                if let (Some(canvas), Some(scene)) = (self.schematic.as_mut(), scene) {
                    self.last_error = scene.warnings().first().cloned();
                    canvas.scene = scene;
                    canvas.ephemeral = Some(next);
                }
                Ok(())
            }
            Err(error) => Err(record_error(&mut self.last_error, error)),
        }
    }

    /// Selects the scene label at `index` for Delete, clearing the
    /// instance selection so Delete cannot remove both kinds.
    fn select_label(&mut self, index: usize) {
        self.last_error = None;
        if let Some(canvas) = self.schematic.as_mut() {
            canvas.selected_label = Some(index);
            canvas.selected.clear();
            canvas.selected_pins.clear();
        }
    }

    /// Removes the selected net label through one patch.
    fn remove_selected_label(&mut self) {
        let Some(index) = self.selected_label_index() else {
            self.last_error = Some("no label selected".to_string());
            return;
        };
        let Some(scene_label) = self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.scene.labels().get(index).cloned())
        else {
            self.clear_selected_label();
            self.last_error = Some("no label selected".to_string());
            return;
        };
        let Some(source) = self.schematic_source() else {
            self.clear_selected_label();
            self.last_error = Some("no schematic is open".to_string());
            return;
        };
        let anchor = scene_label.position();
        let Some(label) = source
            .labels()
            .iter()
            .find(|candidate| {
                candidate.net == scene_label.net()
                    && ir_position_to_canvas(candidate.position) == anchor
            })
            .cloned()
        else {
            self.clear_selected_label();
            self.last_error = Some("selected label is not in the schematic".to_string());
            return;
        };
        let operation = match PatchOp::remove_label(label) {
            Ok(operation) => operation,
            Err(error) => {
                self.last_error = Some(error.to_string());
                return;
            }
        };
        if self.schematic_in_session().is_some() {
            let _ = self.apply_patch(vec![operation]);
            return;
        }
        match SchematicPatch::new(vec![operation]).apply(&source) {
            Ok(next) => {
                let scene = self
                    .schematic
                    .as_ref()
                    .map(|canvas| SchematicScene::layout_with_positions(&next, &canvas.placements));
                if let (Some(canvas), Some(scene)) = (self.schematic.as_mut(), scene) {
                    self.last_error = scene.warnings().first().cloned();
                    canvas.scene = scene;
                    canvas.ephemeral = Some(next);
                }
                self.clear_selected_label();
            }
            Err(error) => self.last_error = Some(error.to_string()),
        }
    }

    /// Pans every open canvas by canvas pixels.
    fn pan_by(&mut self, dx: f32, dy: f32) {
        self.viewport.pan_by(dx, dy);
        if let Some(layout) = self.layout.as_mut() {
            Self::pan_layout(layout, dx, dy);
        }
    }

    fn pan_layout(layout: &mut LayoutCanvas, dx: f32, dy: f32) {
        layout.viewport.offset_x += dx;
        layout.viewport.offset_y += dy;
        if let Some(session) = layout.session.as_ref() {
            layout.scene =
                LayoutScene::build(&session.layout, &session.layout.top, layout.viewport);
        }
    }

    /// Zooms every open canvas around its centre.
    fn zoom(&mut self, factor: f32) {
        self.viewport.zoom_by(factor);
        if let Some(layout) = self.layout.as_mut() {
            Self::zoom_layout(layout, factor);
        }
    }

    fn zoom_layout(layout: &mut LayoutCanvas, factor: f32) {
        let zoom = (layout.zoom * factor).clamp(ds::zoom::MIN, ds::zoom::MAX);
        let factor = zoom / layout.zoom;
        layout.zoom = zoom;
        let center_x = layout.viewport.width / 2.0;
        let center_y = layout.viewport.height / 2.0;
        let world_x = (center_x - layout.viewport.offset_x) / layout.viewport.scale;
        let world_y = (center_y - layout.viewport.offset_y) / layout.viewport.scale;
        layout.viewport.scale *= factor;
        layout.viewport.offset_x = center_x - world_x * layout.viewport.scale;
        layout.viewport.offset_y = center_y - world_y * layout.viewport.scale;
        if let Some(session) = layout.session.as_ref() {
            layout.scene =
                LayoutScene::build(&session.layout, &session.layout.top, layout.viewport);
        }
    }

    /// Fits the schematic scene into the canvas, centred with padding.
    fn fit_schematic(&mut self) {
        let Some(bounds) = self.schematic.as_ref().map(|canvas| canvas.scene.bounds()) else {
            return;
        };
        let (width, height) = self.canvas_size;
        let padding = space.xxl;
        let available_width = (width - 2.0 * padding).max(1.0);
        let available_height = (height - 2.0 * padding).max(1.0);
        let span_x = bounds.width.max(1.0);
        let span_y = bounds.height.max(1.0);
        let zoom = (available_width / span_x)
            .min(available_height / span_y)
            .clamp(ds::zoom::MIN, ds::zoom::MAX);
        self.viewport = CanvasViewport {
            zoom,
            pan_x: (width - span_x * zoom) / 2.0 - bounds.x * zoom,
            pan_y: (height - span_y * zoom) / 2.0 - bounds.y * zoom,
        };
    }

    /// Resets every open canvas to its fitted view.
    fn zoom_fit(&mut self) {
        if self.schematic.is_some() {
            self.fit_schematic();
        } else {
            self.viewport = CanvasViewport::default();
        }
        if let Some(layout) = self.layout.as_mut() {
            layout.zoom = 1.0;
            layout.viewport = layout.fit;
            if let Some(session) = layout.session.as_ref() {
                layout.scene =
                    LayoutScene::build(&session.layout, &session.layout.top, layout.viewport);
            }
        }
    }

    /// Zoom percentage shown in the status bar.
    fn zoom_percent(&self) -> u32 {
        if self.schematic.is_some() {
            self.viewport.percent()
        } else if let Some(layout) = self.layout.as_ref() {
            (layout.zoom * 100.0).round() as u32
        } else {
            100
        }
    }

    /// Window-space origin of the centre canvas.
    ///
    /// The shell is a fixed column (title, menu, toolbar) over a row whose
    /// left edge is the left dock, so the origin is exact token arithmetic.
    fn canvas_origin(&self) -> (f32, f32) {
        (
            self.left_dock_width(),
            metrics.title_bar_height + metrics.menu_bar_height + metrics.toolbar_height,
        )
    }

    /// Width of the left dock, zero when it holds no panels.
    fn left_dock_width(&self) -> f32 {
        if self.workspace.dock(Dock::Left).is_empty() {
            space.zero
        } else {
            metrics.sidebar_width
        }
    }

    /// Width of the right dock, zero when it holds no panels.
    fn right_dock_width(&self) -> f32 {
        if self.workspace.dock(Dock::Right).is_empty() {
            space.zero
        } else {
            metrics.inspector_width
        }
    }

    /// Height of the bottom dock, zero when empty and only its tabs when
    /// collapsed.
    fn bottom_dock_height(&self) -> f32 {
        let area = self.workspace.dock(Dock::Bottom);
        if area.is_empty() {
            space.zero
        } else if area.collapsed {
            metrics.tab_height + space.sm
        } else {
            metrics.bottom_dock_height
        }
    }

    /// Converts a window position to canvas-local pixels.
    fn canvas_local(&self, position: gpui_kit::Point<gpui_kit::Pixels>) -> (f32, f32) {
        let (origin_x, origin_y) = self.canvas_origin();
        (
            f32::from(position.x) - origin_x,
            f32::from(position.y) - origin_y,
        )
    }

    /// Converts a window position to schematic scene coordinates.
    fn canvas_to_scene(&self, position: gpui_kit::Point<gpui_kit::Pixels>) -> (f32, f32) {
        let (x, y) = self.canvas_local(position);
        self.viewport.unmap(x, y)
    }

    /// Undo: the durable layout history when a layout is open, else the
    /// in-memory schematic history saved through the revision-checked store.
    fn undo(&mut self) {
        if self.layout.is_some() {
            let _ = self.undo_layout();
        } else {
            let _ = self.undo_schematic();
        }
    }

    /// Redo, symmetric with [`Workbench::undo`].
    fn redo(&mut self) {
        if self.layout.is_some() {
            let _ = self.redo_layout();
        } else {
            let _ = self.redo_schematic();
        }
    }

    fn undo_schematic(&mut self) -> Result<(), String> {
        self.step_schematic_history(true)
    }

    fn redo_schematic(&mut self) -> Result<(), String> {
        self.step_schematic_history(false)
    }

    /// Moves one snapshot between the undo and redo stacks by saving it as a
    /// new revision of the store (never by rewriting an old revision).
    fn step_schematic_history(&mut self, undo: bool) -> Result<(), String> {
        let (source, destination) = if undo {
            (&mut self.schematic_undo, &mut self.schematic_redo)
        } else {
            (&mut self.schematic_redo, &mut self.schematic_undo)
        };
        let Some(snapshot) = source.pop() else {
            let message = if undo {
                "nothing to undo"
            } else {
                "nothing to redo"
            }
            .to_string();
            self.last_error = Some(message.clone());
            return Err(message);
        };
        let outcome = match self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.session.as_ref())
        {
            Some(session) => SchematicStore::save(&session.root, session.revision, &snapshot)
                .map(|saved| (saved, session.schematic.clone())),
            None => Err(no_schematic()),
        };
        match outcome {
            Ok((saved, current)) => {
                destination.push(current);
                self.adopt_schematic_state(saved);
                Ok(())
            }
            Err(error) => {
                source.push(snapshot);
                let message = error.to_string();
                self.last_error = Some(message.clone());
                Err(message)
            }
        }
    }

    /// Keyboard shortcuts of the shell.
    ///
    /// Only runs when the shell itself holds focus, so typing in an input
    /// field never triggers canvas commands.
    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The inline label editor owns the keyboard while it is open: the
        // text field holds focus, so the shell-focus gate below would
        // swallow its Enter/Escape. Escape cancels the editor, Enter
        // commits it, and every other key reaches the text field.
        if self.label_edit.is_some() {
            match event.keystroke.key.as_str() {
                "escape" => self.cancel_label_edit(),
                "enter" => self.commit_label_edit(window, cx),
                _ => return,
            }
            cx.notify();
            return;
        }
        if !self
            .focus
            .as_ref()
            .is_some_and(|focus| focus.is_focused(window))
        {
            return;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let command = modifiers.control || modifiers.platform;
        // The command palette owns the keyboard while it is open.
        if self.palette_open {
            self.handle_palette_key(event, command, window, cx);
            return;
        }
        if command && matches!(key, "k" | "K") {
            self.open_palette();
            cx.notify();
            return;
        }
        // In Probe mode the number row picks/assigns highlight groups instead
        // of its normal bindings (0 is Fit outside Probe).
        if self.mode() == CanvasMode::Probe
            && !command
            && let Some(group) = group_key(key)
        {
            self.assign_probe_group(group);
            cx.notify();
            return;
        }
        // The waveform canvas owns the arrows and its letter shortcuts while
        // it is the visible canvas (see the waveform section of the help).
        // Cursors are hidden and inert in eye, histogram, and Smith modes: their
        // keys are consumed here so they cannot fall through to the
        // schematic shortcuts below.
        if self.waveform_active() && !command {
            if matches!(key, "left" | "right" | "a" | "b" | "x" | "s")
                && self
                    .waveform
                    .as_ref()
                    .is_some_and(|view| view.cursors_hidden())
            {
                cx.notify();
                return;
            }
            match key {
                "left" | "right" => {
                    let direction = if key == "left" { -1 } else { 1 };
                    if let Some(view) = self.waveform.as_mut() {
                        view.nudge_cursor(direction, modifiers.shift);
                    }
                    cx.notify();
                    return;
                }
                "a" => self.set_waveform_cursor(CursorId::A, cx),
                "b" => self.set_waveform_cursor(CursorId::B, cx),
                "x" => {
                    if let Some(view) = self.waveform.as_mut() {
                        view.toggle_cursor_shared();
                    }
                    cx.notify();
                }
                "s" => {
                    if let Some(view) = self.waveform.as_mut() {
                        view.toggle_cursor_snap();
                    }
                    cx.notify();
                }
                "m" => {
                    if let Some(view) = self.waveform.as_mut() {
                        let current = view.measurement().template;
                        let index = MeasurementTemplate::ALL
                            .iter()
                            .position(|template| *template == current)
                            .unwrap_or(0);
                        let next =
                            MeasurementTemplate::ALL[(index + 1) % MeasurementTemplate::ALL.len()];
                        view.set_measurement_template(next);
                    }
                    cx.notify();
                }
                _ => {}
            }
        }
        match key {
            "z" | "Z" if command => {
                if modifiers.shift {
                    self.redo();
                } else {
                    self.undo();
                }
            }
            "y" | "Y" if command => self.redo(),
            "=" | "+" => self.zoom(ds::zoom::STEP),
            "-" | "_" => self.zoom(1.0 / ds::zoom::STEP),
            "0" => self.zoom_fit(),
            "delete" | "backspace" => self.delete_selection(),
            "escape" => {
                // Documented unwind: menu/overlay, in-progress gesture, tool,
                // then selection.
                if self.open_menu.is_some() {
                    self.open_menu = None;
                } else if self.help_open {
                    self.help_open = false;
                } else if self.waveform_drag.is_some() {
                    self.waveform_drag = None;
                } else if self.drag_move.is_some() {
                    self.cancel_drag_move();
                } else if self.wire_drag.is_some() {
                    self.cancel_wire_drag();
                } else if self.pending_merge.is_some() {
                    self.pending_merge = None;
                } else if self.pending_pin.is_some() {
                    self.pending_pin = None;
                } else if self.marquee.is_some() {
                    self.marquee = None;
                } else if self.draw_in_progress() {
                    // Esc unwinds one level: cancel the draw gesture
                    // (staying in Draw), then Draw itself, then selection.
                    self.cancel_draw_gesture();
                } else if self.pcell_is_armed() {
                    // Esc unwinds one level: disarm the PCell (staying in
                    // Place), then Place itself falls through to Select.
                    self.disarm_pcell();
                } else if self.selected_label_index().is_some() {
                    self.clear_selected_label();
                } else if self
                    .schematic
                    .as_ref()
                    .is_some_and(|canvas| !canvas.selected_pins.is_empty())
                {
                    if let Some(canvas) = self.schematic.as_mut() {
                        canvas.selected_pins.clear();
                    }
                } else if self.mode() != CanvasMode::Select {
                    self.set_mode(CanvasMode::Select);
                } else if let Some(canvas) = self.schematic.as_mut() {
                    canvas.selected.clear();
                }
            }
            "left" => self.nudge(-1, 0),
            "right" => self.nudge(1, 0),
            "up" => self.nudge(0, -1),
            "down" => self.nudge(0, 1),
            "n" => self.set_mode(CanvasMode::Probe),
            "?" => self.help_open = !self.help_open,
            "/" if modifiers.shift => self.help_open = !self.help_open,
            "enter" if self.draw_points_finishable() => self.finish_draw_points(cx),
            "enter" if command => self.simulate_open_schematic(),
            _ => return,
        }
        cx.notify();
    }

    /// Runs one menu command.
    fn menu_action(&mut self, action: MenuAction, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            MenuAction::OpenProject => self.begin_open_project(window, cx),
            MenuAction::Undo => self.undo(),
            MenuAction::Redo => self.redo(),
            MenuAction::Delete => self.delete_selection(),
            MenuAction::ZoomIn => self.zoom(ds::zoom::STEP),
            MenuAction::ZoomOut => self.zoom(1.0 / ds::zoom::STEP),
            MenuAction::ZoomFit => self.zoom_fit(),
            MenuAction::CycleSidebar => {
                let left = self.workspace.dock_mut(Dock::Left);
                left.move_active(1);
            }
            MenuAction::SelectMode => self.set_mode(CanvasMode::Select),
            MenuAction::MoveMode => self.set_mode(CanvasMode::Move),
            MenuAction::WireMode => self.set_mode(CanvasMode::Wire),
            MenuAction::MeasureMode => self.set_mode(CanvasMode::Measure),
            MenuAction::ProbeMode => self.set_mode(CanvasMode::Probe),
            MenuAction::DrawMode => self.enter_draw_mode(),
            MenuAction::PlaceMode => self.enter_place_mode(),
            MenuAction::PresetHierarchy => self.apply_activity(Activity::Hierarchy),
            MenuAction::PresetDesign => self.apply_activity(Activity::Design),
            MenuAction::PresetVerification => self.apply_activity(Activity::Verification),
            MenuAction::PresetWaveform => self.apply_activity(Activity::Waveform),
            MenuAction::ResetLayout => self.workspace = Workspace::default_layout(),
            MenuAction::Simulate => self.simulate_open_schematic(),
            MenuAction::ShowHelp => self.help_open = true,
        }
    }

    /// Canvas that owns the mode chip.
    fn active_canvas(&self) -> ActiveCanvas {
        match (self.schematic.is_some(), self.layout.is_some()) {
            (true, false) => ActiveCanvas::Schematic,
            (false, true) => ActiveCanvas::Layout,
            (true, true) => self.active_canvas,
            (false, false) => self.active_canvas,
        }
    }

    /// Mode of the active canvas, or the shell default when none is open.
    fn mode(&self) -> CanvasMode {
        match self.active_canvas() {
            ActiveCanvas::Schematic => self.schematic.as_ref().map(|canvas| canvas.mode),
            ActiveCanvas::Layout => self.layout.as_ref().map(|canvas| canvas.mode),
        }
        .unwrap_or(self.default_mode)
    }

    /// Switches the active canvas's tool, cancelling gestures the old tool
    /// owned. Every canvas keeps its own mode; this only changes the active
    /// one.
    fn set_mode(&mut self, mode: CanvasMode) {
        self.last_error = None;
        self.default_mode = mode;
        match self.active_canvas() {
            ActiveCanvas::Schematic => {
                if let Some(canvas) = self.schematic.as_mut() {
                    if canvas.mode == mode {
                        return;
                    }
                    canvas.mode = mode;
                }
            }
            ActiveCanvas::Layout => {
                if let Some(canvas) = self.layout.as_mut() {
                    if canvas.mode == mode {
                        return;
                    }
                    canvas.mode = mode;
                }
            }
        }
        self.pending_pin = None;
        self.pending_merge = None;
        self.cancel_drag_move();
        self.cancel_wire_drag();
        self.cancel_draw_gesture();
        self.suppress_next_pin_click = None;
        self.cancel_label_edit();
        self.marquee = None;
        self.measure_start = None;
        self.measure_end = None;
        if mode != CanvasMode::Place {
            self.disarm_pcell();
        }
    }

    /// Canvas under a window position (the layout docks right of the
    /// schematic when both are open).
    fn canvas_at(&self, position: gpui_kit::Point<gpui_kit::Pixels>) -> ActiveCanvas {
        match (self.schematic.is_some(), self.layout.is_some()) {
            (false, true) => ActiveCanvas::Layout,
            (true, false) => ActiveCanvas::Schematic,
            (true, true) => {
                let (origin_x, _) = self.canvas_origin();
                if f32::from(position.x) - origin_x >= self.layout_canvas_left() {
                    ActiveCanvas::Layout
                } else {
                    ActiveCanvas::Schematic
                }
            }
            (false, false) => self.active_canvas,
        }
    }

    /// Left edge of the layout canvas inside the canvas area.
    fn layout_canvas_left(&self) -> f32 {
        if self.schematic.is_some() {
            (self.canvas_size.0 - metrics.canvas_width).max(space.zero)
        } else {
            space.zero
        }
    }

    /// Engineering coordinates of a canvas-local pixel position.
    fn engineering_at(&self, active: ActiveCanvas, x: f32, y: f32) -> (f32, f32) {
        match active {
            ActiveCanvas::Schematic => self.viewport.unmap(x, y),
            ActiveCanvas::Layout => match self.layout.as_ref() {
                Some(layout) => {
                    let viewport = layout.viewport;
                    let local_x = x - self.layout_canvas_left();
                    (
                        (local_x - viewport.offset_x) / viewport.scale,
                        (y - viewport.offset_y) / viewport.scale,
                    )
                }
                None => (x, y),
            },
        }
    }

    // --- Command palette ---

    /// Opens the command palette with a clean query.
    fn open_palette(&mut self) {
        self.palette_open = true;
        self.palette_query.clear();
        self.palette_selected = 0;
        self.open_menu = None;
        self.help_open = false;
    }

    /// Closes the command palette.
    fn close_palette(&mut self) {
        self.palette_open = false;
    }

    /// Commands matching the current query, best match first.
    fn palette_entries(&self) -> Vec<MenuAction> {
        let query = self.palette_query.trim();
        let mut scored: Vec<(i32, usize, MenuAction)> = MenuAction::ALL
            .iter()
            .enumerate()
            .filter_map(|(index, action)| {
                let haystack = format!(
                    "{} {} {}",
                    action.label(),
                    action.group(),
                    action.keywords()
                );
                fuzzy_score(query, &haystack).map(|score| (score, index, *action))
            })
            .collect();
        scored.sort_by_key(|(score, index, action)| {
            (
                palette_group_rank(action.group()),
                std::cmp::Reverse(*score),
                *index,
            )
        });
        scored.into_iter().map(|(_, _, action)| action).collect()
    }

    /// Moves the palette highlight, wrapping at both ends.
    fn move_palette_selection(&mut self, delta: i32) {
        let entries = self.palette_entries();
        if entries.is_empty() {
            self.palette_selected = 0;
            return;
        }
        let length = entries.len() as i32;
        self.palette_selected = (self.palette_selected as i32 + delta).rem_euclid(length) as usize;
    }

    /// Runs the highlighted palette command through the shared dispatcher.
    fn run_palette_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entries = self.palette_entries();
        if let Some(action) = entries.get(self.palette_selected).copied() {
            self.palette_open = false;
            self.menu_action(action, window, cx);
        }
    }

    /// Keyboard handling while the command palette is open: arrows navigate,
    /// Enter runs, Esc closes, and printable keys extend the fuzzy query.
    fn handle_palette_key(
        &mut self,
        event: &KeyDownEvent,
        command: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.keystroke.key.as_str() {
            "escape" => self.close_palette(),
            "up" => self.move_palette_selection(-1),
            "down" => self.move_palette_selection(1),
            "enter" => self.run_palette_selection(window, cx),
            "backspace" => {
                if self.palette_query.pop().is_some() {
                    self.palette_selected = 0;
                }
            }
            "k" | "K" if command => self.close_palette(),
            _ => {
                if !command
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.platform
                    && let Some(text) = event.keystroke.key_char.as_deref()
                    && !text.chars().any(char::is_control)
                {
                    self.palette_query.push_str(text);
                    self.palette_selected = 0;
                }
            }
        }
        cx.notify();
    }

    /// Attaches a result set to the centre canvas as a waveform panel.
    ///
    /// Layout and schematic take precedence when attached: the canvas paints
    /// the layout first, then the schematic, and the waveform panel is not
    /// shown.
    pub fn with_results(mut self, results: ResultSet) -> Self {
        self.open_results(results);
        self
    }

    /// Whether the waveform panel is the visible canvas: a result set is
    /// loaded and no schematic, layout, or symbol takes precedence over it.
    fn waveform_active(&self) -> bool {
        self.waveform.is_some()
            && self.schematic.is_none()
            && self.layout.is_none()
            && self.symbol.is_none()
    }

    /// Window-space origin of the waveform plot: the canvas origin plus the
    /// waveform panel padding. Like [`Self::canvas_origin`] this is exact
    /// token arithmetic because the shell layout is fixed.
    fn waveform_plot_origin(&self) -> (f32, f32) {
        let (x, y) = self.canvas_origin();
        (x + space.lg, y + space.lg)
    }

    /// Engineering X under a window position on the waveform plot.
    fn waveform_x_at(&self, position: gpui_kit::Point<gpui_kit::Pixels>) -> Option<f64> {
        let view = self.waveform.as_ref()?;
        let (origin_x, _) = self.waveform_plot_origin();
        let local_x = f32::from(position.x) - origin_x;
        view.x_at_plot(local_x, metrics.waveform_width)
    }

    /// Starts a cursor drag at `position`: the nearest cursor becomes active
    /// and moves there. Alt temporarily frees snapping. Cursors are hidden
    /// and inert in eye, histogram, and Smith modes, so drags never start there.
    fn begin_waveform_drag(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        modifiers: gpui_kit::Modifiers,
    ) {
        if self
            .waveform
            .as_ref()
            .is_some_and(|view| view.cursors_hidden())
        {
            return;
        }
        let Some(x) = self.waveform_x_at(position) else {
            return;
        };
        let Some(view) = self.waveform.as_mut() else {
            return;
        };
        let id = view.nearest_cursor(x);
        view.set_active_cursor(id);
        let snap = if modifiers.alt {
            CursorSnap::Free
        } else {
            view.cursors().snap()
        };
        view.place_cursor_with(id, x, snap);
        self.waveform_drag = Some(id);
    }

    /// Continues a drag: moves the dragged cursor (both while shared).
    /// Inert in eye, histogram, and Smith modes (see [`Self::begin_waveform_drag`]).
    fn drag_waveform_cursor(
        &mut self,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        modifiers: gpui_kit::Modifiers,
    ) {
        if self
            .waveform
            .as_ref()
            .is_some_and(|view| view.cursors_hidden())
        {
            return;
        }
        let Some(id) = self.waveform_drag else {
            return;
        };
        let Some(x) = self.waveform_x_at(position) else {
            return;
        };
        let Some(view) = self.waveform.as_mut() else {
            return;
        };
        let snap = if modifiers.alt {
            CursorSnap::Free
        } else {
            view.cursors().snap()
        };
        view.place_cursor_with(id, x, snap);
    }

    /// Creates the exact-X, level, and typed VCD path inputs on first render.
    ///
    /// There is no native file-dialog API in this gpui-kit version, so both
    /// VCD import controls are typed paths with an explicit Import button,
    /// like the Hierarchy project picker.
    fn ensure_waveform_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.waveform_x_input.is_none() {
            self.waveform_x_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
        if self.waveform_level_input.is_none() {
            self.waveform_level_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
        if self.vcd_path_input.is_none() {
            self.vcd_path_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
        if self.waveform_vcd_path_input.is_none() {
            self.waveform_vcd_path_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
        if self.vcd_export_path_input.is_none() {
            self.vcd_export_path_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
        if self.waveform_vcd_export_path_input.is_none() {
            self.waveform_vcd_export_path_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
        if self.vcd_export_threshold_input.is_none() {
            self.vcd_export_threshold_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
        if self.waveform_vcd_export_threshold_input.is_none() {
            self.waveform_vcd_export_threshold_input =
                Some(cx.new(|cx| InputState::new(window, cx)));
        }
        if self.waveform_csv_export_path_input.is_none() {
            self.waveform_csv_export_path_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
        if self.waveform_png_export_path_input.is_none() {
            self.waveform_png_export_path_input = Some(cx.new(|cx| InputState::new(window, cx)));
        }
    }

    /// Text currently in the Signals panel VCD path field.
    fn vcd_path_value(&self, cx: &Context<Self>) -> String {
        self.vcd_path_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Text currently in the centre waveform panel VCD path field.
    fn waveform_vcd_path_value(&self, cx: &Context<Self>) -> String {
        self.waveform_vcd_path_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Text currently in the Signals panel VCD export path field.
    fn vcd_export_path_value(&self, cx: &Context<Self>) -> String {
        self.vcd_export_path_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Text currently in the centre waveform panel VCD export path field.
    fn waveform_vcd_export_path_value(&self, cx: &Context<Self>) -> String {
        self.waveform_vcd_export_path_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Text currently in the Signals panel export threshold field.
    fn vcd_export_threshold_value(&self, cx: &Context<Self>) -> String {
        self.vcd_export_threshold_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Text currently in the centre waveform panel export threshold field.
    fn waveform_vcd_export_threshold_value(&self, cx: &Context<Self>) -> String {
        self.waveform_vcd_export_threshold_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Text currently in the centre waveform panel CSV export path field.
    fn waveform_csv_export_path_value(&self, cx: &Context<Self>) -> String {
        self.waveform_csv_export_path_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Text currently in the centre waveform panel PNG export path field.
    fn waveform_png_export_path_value(&self, cx: &Context<Self>) -> String {
        self.waveform_png_export_path_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Exports to the VCD path typed into the Signals panel.
    fn apply_vcd_export(&mut self, cx: &mut Context<Self>) {
        let path = self.vcd_export_path_value(cx);
        let threshold = self.vcd_export_threshold_value(cx);
        self.export_typed_vcd(&path, &threshold, cx);
    }

    /// Exports to the VCD path typed into the centre waveform panel.
    fn apply_waveform_vcd_export(&mut self, cx: &mut Context<Self>) {
        let path = self.waveform_vcd_export_path_value(cx);
        let threshold = self.waveform_vcd_export_threshold_value(cx);
        self.export_typed_vcd(&path, &threshold, cx);
    }

    /// Exports one typed path/threshold pair; failures land in
    /// `waveform_export_error` (shown as `error: <message>`) and success in
    /// `waveform_export_confirmation`, both leaving the view unchanged. An
    /// empty threshold field means the per-signal midpoint default.
    fn export_typed_vcd(&mut self, path_text: &str, threshold_text: &str, cx: &mut Context<Self>) {
        let path = path_text.trim();
        if path.is_empty() {
            self.waveform_export_confirmation = None;
            self.waveform_export_error = Some("enter a VCD export path".to_string());
            cx.notify();
            return;
        }
        match parse_export_threshold(threshold_text) {
            Ok(threshold) => {
                let _ = self.export_vcd(Path::new(path), threshold);
            }
            Err(message) => {
                self.waveform_export_confirmation = None;
                self.waveform_export_error = Some(message);
            }
        }
        cx.notify();
    }

    /// Exports to the CSV path typed into the centre waveform panel.
    fn apply_waveform_csv_export(&mut self, cx: &mut Context<Self>) {
        let path = self.waveform_csv_export_path_value(cx);
        self.export_typed_csv(&path, cx);
    }

    /// Exports one typed CSV path; failures land in
    /// `waveform_csv_export_error` (shown as `error: <message>`) and success
    /// in `waveform_csv_export_confirmation`, leaving the view unchanged.
    fn export_typed_csv(&mut self, path_text: &str, cx: &mut Context<Self>) {
        let path = path_text.trim();
        if path.is_empty() {
            self.waveform_csv_export_confirmation = None;
            self.waveform_csv_export_error = Some("enter a CSV export path".to_string());
            cx.notify();
            return;
        }
        let _ = self.export_csv(Path::new(path));
        cx.notify();
    }

    /// Exports to the PNG path typed into the centre waveform panel.
    fn apply_waveform_png_export(&mut self, cx: &mut Context<Self>) {
        let path = self.waveform_png_export_path_value(cx);
        self.export_typed_png(&path, cx);
    }

    /// Exports one typed PNG path; failures land in
    /// `waveform_png_export_error` (shown as `error: <message>`) and success
    /// in `waveform_png_export_confirmation`, leaving the view unchanged.
    fn export_typed_png(&mut self, path_text: &str, cx: &mut Context<Self>) {
        let path = path_text.trim();
        if path.is_empty() {
            self.waveform_png_export_confirmation = None;
            self.waveform_png_export_error = Some("enter a PNG export path".to_string());
            cx.notify();
            return;
        }
        let _ = self.export_png(Path::new(path));
        cx.notify();
    }

    /// Imports the VCD path typed into the Signals panel.
    fn apply_vcd_import(&mut self, cx: &mut Context<Self>) {
        let text = self.vcd_path_value(cx);
        self.import_typed_vcd(&text, cx);
    }

    /// Imports the VCD path typed into the centre waveform panel.
    fn apply_waveform_vcd_import(&mut self, cx: &mut Context<Self>) {
        let text = self.waveform_vcd_path_value(cx);
        self.import_typed_vcd(&text, cx);
    }

    /// Imports one typed VCD path; failures land in `waveform_error` (shown
    /// as `error: <message>`) and leave the previous waveform view unchanged.
    fn import_typed_vcd(&mut self, text: &str, cx: &mut Context<Self>) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            self.waveform_error = Some("enter a VCD file path".to_string());
        } else {
            // `open_vcd` records the error itself; the result is ignored here
            // because the panels render `waveform_error`.
            let _ = self.open_vcd(Path::new(trimmed));
        }
        cx.notify();
    }

    /// Text currently in the exact-X field.
    fn waveform_x_value(&self, cx: &Context<Self>) -> String {
        self.waveform_x_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Text currently in the level field.
    fn waveform_level_value(&self, cx: &Context<Self>) -> String {
        self.waveform_level_input
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Applies the exact-X field to the active cursor (never snapped).
    /// Cursors are hidden and inert in eye, histogram, and Smith modes,
    /// so this is rejected there (naming the active mode).
    fn apply_waveform_x(&mut self, cx: &mut Context<Self>) {
        let hidden = self.waveform.as_ref().and_then(|view| {
            if view.in_histogram_mode() {
                Some("cursors are hidden in histogram mode")
            } else if view.in_smith_mode() {
                Some("cursors are hidden in smith mode")
            } else if view.in_eye_mode() {
                Some("cursors are hidden in eye mode")
            } else {
                None
            }
        });
        if let Some(message) = hidden {
            self.waveform_error = Some(message.to_string());
            cx.notify();
            return;
        }
        let text = self.waveform_x_value(cx);
        match text.trim().parse::<f64>() {
            Ok(x) if x.is_finite() => {
                if let Some(view) = self.waveform.as_mut() {
                    let id = view.cursors().active();
                    view.set_cursor_x(id, x);
                }
                self.waveform_error = None;
            }
            _ => {
                self.waveform_error =
                    Some(format!("cursor X must be a finite number, found {text:?}"));
            }
        }
        cx.notify();
    }

    /// Applies the level-fraction field to the measurement templates.
    fn apply_waveform_level(&mut self, cx: &mut Context<Self>) {
        let text = self.waveform_level_value(cx);
        match text.trim().parse::<f64>() {
            Ok(level) if (0.0..=1.0).contains(&level) => {
                if let Some(view) = self.waveform.as_mut() {
                    view.set_measurement_level(level);
                }
                self.waveform_error = None;
            }
            _ => {
                self.waveform_error = Some(format!(
                    "level must be a fraction in [0, 1], found {text:?}"
                ));
            }
        }
        cx.notify();
    }

    /// Makes `id` the active waveform cursor. Inert in eye, histogram, and
    /// Smith modes, where the cursors are hidden (their positions are
    /// preserved for the restore).
    fn set_waveform_cursor(&mut self, id: CursorId, cx: &mut Context<Self>) {
        if let Some(view) = self.waveform.as_mut()
            && !view.cursors_hidden()
        {
            view.set_active_cursor(id);
        }
        cx.notify();
    }

    /// Toggles eye mode on the waveform view.
    ///
    /// Entering validates the selected (or first visible) signal in the pure
    /// model: a non-periodic signal records its named error in
    /// `waveform_error` (rendered as `error: <message>`) and the previous
    /// plot mode stays on screen. A successful toggle clears any stale
    /// waveform error.
    fn toggle_waveform_eye(&mut self) {
        let result = {
            let Some(view) = self.waveform.as_mut() else {
                return;
            };
            view.toggle_eye_mode()
        };
        match result {
            Ok(_) => self.waveform_error = None,
            Err(error) => self.waveform_error = Some(error.0),
        }
    }

    /// Toggles histogram mode on the waveform view.
    ///
    /// Entering validates the selected (or first visible) signal in the
    /// pure model: a signal with no finite samples (or no visible signal)
    /// records its named error in `waveform_error` (rendered as
    /// `error: <message>`) and the previous plot mode stays on screen.
    /// Measurements are unaffected either way: they always compute on the
    /// raw samples, as in eye mode. A successful toggle clears any stale
    /// waveform error.
    fn toggle_waveform_histogram(&mut self) {
        let result = {
            let Some(view) = self.waveform.as_mut() else {
                return;
            };
            view.toggle_histogram_mode()
        };
        match result {
            Ok(_) => self.waveform_error = None,
            Err(error) => self.waveform_error = Some(error.0),
        }
    }

    /// Toggles Smith-chart mode on the waveform view.
    ///
    /// Entering validates the chosen pair in the pure model: no complete
    /// `<base>.re`/`<base>.im` pair (or mismatched partners) records its
    /// named error in `waveform_error` (rendered as `error: <message>`)
    /// and the previous plot mode stays on screen. Measurements are
    /// unaffected either way: they always compute on the raw samples, as
    /// in eye and histogram modes. A successful toggle clears any stale
    /// waveform error.
    fn toggle_waveform_smith(&mut self) {
        let result = {
            let Some(view) = self.waveform.as_mut() else {
                return;
            };
            view.toggle_smith_mode()
        };
        match result {
            Ok(_) => self.waveform_error = None,
            Err(error) => self.waveform_error = Some(error.0),
        }
    }

    /// Load a project read-only from a root directory, restoring the
    /// persisted workspace layout (a corrupt file falls back to the default
    /// preset and is reported in `workspace_error`).
    pub fn open(root: &Path) -> Result<Self, crate::project::ProjectStoreError> {
        let snapshot = crate::project::ProjectStore::open_snapshot(root)?;
        let mut workbench = Self::new(Some(snapshot), Some(root.to_path_buf()));
        workbench.restore_workspace(root);
        Ok(workbench)
    }

    /// Restores `.icstudio/workspace.json`, falling back to the default
    /// preset with a visible error when the file is unreadable or invalid.
    fn restore_workspace(&mut self, root: &Path) {
        match crate::workspace::load(root) {
            Ok(Some(file)) => {
                let display_resources_path = file.display_resources_path;
                self.workspace = file.current;
                self.saved_workspaces = file.saved;
                self.workspace_error = None;
                self.restore_display_resources(display_resources_path);
            }
            Ok(None) => self.restore_display_resources(None),
            Err(error) => {
                self.workspace = Workspace::default_layout();
                self.workspace_error = Some(error.to_string());
                self.restore_display_resources(None);
            }
        }
    }

    /// Opens a display-resources file and drives the LSW and canvas colours
    /// from it.
    ///
    /// The file is parsed with [`DisplayCodec`]. On success, shapes and LSW
    /// rows whose `(layer, datatype)` matches an entry take that entry's
    /// name and `color_rgb`; unmatched pairs keep the synthesized name and
    /// the design token colour cycle, and the path is remembered in the
    /// workspace session state so reopening the workbench restores it. On
    /// any read or parse failure the error is shown as `error: <message>`
    /// (inspector banner and LSW), the previously loaded resources (if any)
    /// stay in effect, and with none loaded the token cycle is kept.
    pub fn open_display_resources(&mut self, path: &Path) {
        match Self::read_display_resources(path) {
            Ok(resources) => {
                self.display_resources = Some(resources);
                self.display_path = Some(path.to_path_buf());
                self.display_error = None;
                self.last_error = None;
                self.persist_workspace();
            }
            Err(message) => {
                self.display_error = Some(message.clone());
                self.last_error = Some(message);
            }
        }
    }

    /// Display resources loaded from a file, when one loaded successfully.
    pub fn display_resources(&self) -> Option<&DisplayResources> {
        self.display_resources.as_ref()
    }

    /// Path of the display file this session loaded or restored, if any.
    pub fn display_path(&self) -> Option<&Path> {
        self.display_path.as_deref()
    }

    /// Reads and parses one display-resources file.
    fn read_display_resources(path: &Path) -> Result<DisplayResources, String> {
        let text = std::fs::read_to_string(path).map_err(|error| {
            format!(
                "cannot read display resources '{}': {error}",
                path.display()
            )
        })?;
        DisplayCodec::deserialize(&text).map_err(|error| error.to_string())
    }

    /// Restores the display resources remembered in the workspace file.
    ///
    /// A missing or corrupt file leaves no resources loaded (the LSW falls
    /// back to synthesized names over the token colour cycle) and surfaces
    /// the error, while the remembered path is kept so fixing the file and
    /// reopening recovers the palette.
    fn restore_display_resources(&mut self, remembered: Option<String>) {
        let Some(raw) = remembered.filter(|text| !text.trim().is_empty()) else {
            self.display_resources = None;
            self.display_path = None;
            self.display_error = None;
            return;
        };
        let path = PathBuf::from(raw);
        match Self::read_display_resources(&path) {
            Ok(resources) => {
                self.display_resources = Some(resources);
                self.display_path = Some(path);
                self.display_error = None;
            }
            Err(message) => {
                self.display_resources = None;
                self.display_path = Some(path);
                self.display_error = Some(message.clone());
                self.last_error = Some(message);
            }
        }
    }

    /// Restores only the remembered display path from the workspace file,
    /// without touching the panel layout (which `restore_workspace` owns).
    ///
    /// `Workbench::new` calls this so every entry point (`open_layout`,
    /// `open_schematic`, `open_project`) reopens with the remembered
    /// palette. A missing workspace file means no remembered path; a
    /// corrupt one is left for `restore_workspace` to surface as a workspace
    /// error rather than masquerading as a display error here.
    fn restore_display_from_workspace_file(&mut self) {
        let Some(root) = self.project_root.clone() else {
            return;
        };
        match crate::workspace::load(&root) {
            Ok(Some(file)) => self.restore_display_resources(file.display_resources_path),
            Ok(None) => self.restore_display_resources(None),
            Err(_) => {}
        }
    }

    /// Opens a project root into this workbench: snapshot, workspace file,
    /// stored design listing, and a cleared design surface.
    ///
    /// There is no native file-dialog API in this gpui-kit version, so the
    /// Hierarchy picker is a typed path with an explicit Open button.
    fn open_project(&mut self, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        match ProjectStore::open_snapshot(root) {
            Ok(snapshot) => {
                self.snapshot = Some(snapshot);
                self.project_root = Some(root.to_path_buf());
                self.selection = None;
                self.schematic = None;
                self.layout = None;
                self.symbol = None;
                self.waveform = None;
                self.markers = MarkerDb::new();
                self.last_drc_run = None;
                self.marker_layout = None;
                self.marker_selected = None;
                self.cross_probe = None;
                self.pending_pin = None;
                self.pending_merge = None;
                self.schematic_undo.clear();
                self.schematic_redo.clear();
                self.restore_workspace(root);
                self.refresh_stored();
                self.refresh_view_links();
                // Keep a display restore failure surfaced, as in install_layout.
                self.last_error = self.display_error.clone();
                if let Some(state) = self.project_path.clone() {
                    state.update(cx, |state, cx| state.set_value("", window, cx));
                }
            }
            Err(error) => {
                self.last_error = Some(format!(
                    "cannot open project at {}: {error}",
                    root.display()
                ));
            }
        }
    }

    /// Current layout plus the named workspaces, as persisted.
    fn workspace_file(&self) -> WorkspaceFile {
        WorkspaceFile {
            current: self.workspace.clone(),
            saved: self.saved_workspaces.clone(),
            display_resources_path: self
                .display_path
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
        }
    }

    /// Persists the workspace under the project root.
    ///
    /// Without a project root the workspaces stay in memory for the session;
    /// that is the documented fallback, not a silent failure.
    fn persist_workspace(&mut self) {
        let Some(root) = self.project_root.clone() else {
            return;
        };
        match crate::workspace::save(&root, &self.workspace_file()) {
            Ok(()) => self.workspace_error = None,
            Err(error) => self.workspace_error = Some(error.to_string()),
        }
    }

    /// Applies one activity preset to the panel layout.
    fn apply_activity(&mut self, activity: Activity) {
        self.workspace.apply_activity(activity);
    }

    /// Saves the current layout under `name` and persists it.
    fn save_workspace(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() {
            self.workspace_error = Some("workspace name is empty".to_string());
            cx.notify();
            return;
        }
        self.saved_workspaces
            .insert(name.to_string(), self.workspace.clone());
        self.persist_workspace();
        cx.notify();
    }

    /// Restores the named workspace.
    fn load_workspace(&mut self, name: &str, cx: &mut Context<Self>) {
        match self.saved_workspaces.get(name).cloned() {
            Some(workspace) => {
                self.workspace = workspace;
                self.persist_workspace();
            }
            None => {
                self.workspace_error = Some(format!("no saved workspace '{name}'"));
            }
        }
        cx.notify();
    }

    /// Deletes the named workspace.
    fn delete_workspace(&mut self, name: &str, cx: &mut Context<Self>) {
        if self.saved_workspaces.remove(name).is_none() {
            self.workspace_error = Some(format!("no saved workspace '{name}'"));
        } else {
            self.persist_workspace();
        }
        cx.notify();
    }

    /// Creates the workspace name input on first render.
    fn ensure_workspace_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace_name.is_none() {
            self.workspace_name = Some(cx.new(|cx| InputState::new(window, cx)));
        }
    }

    /// Creates the project-root input on first render.
    fn ensure_project_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project_path.is_none() {
            self.project_path = Some(cx.new(|cx| InputState::new(window, cx)));
        }
    }

    /// Reveals the Hierarchy panel and focuses the typed project-root field.
    fn begin_open_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.activate(PanelKind::Hierarchy);
        match self.project_path.clone() {
            Some(state) => {
                let focus = state.read(cx).presentation().focus_handle().clone();
                focus.focus(window, cx);
            }
            None => {
                self.last_error =
                    Some("project picker is not ready; open the Hierarchy panel".to_string());
            }
        }
    }

    /// Opens the path typed into the Hierarchy project picker.
    fn open_project_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.project_path.clone() else {
            return;
        };
        let text = state.read(cx).value().trim().to_string();
        if text.is_empty() {
            self.last_error = Some("enter a project root path".to_string());
            return;
        }
        self.open_project(&PathBuf::from(text), window, cx);
    }

    /// Name currently typed into the workspace field.
    fn workspace_name_value(&self, cx: &Context<Self>) -> String {
        self.workspace_name
            .as_ref()
            .map(|state| state.read(cx).value().to_string())
            .unwrap_or_default()
    }

    /// Headless summary identical to `ICStudio` headless output.
    pub fn headless_summary(&self) -> String {
        match &self.snapshot {
            Some(snapshot) => snapshot.summary_json(),
            None => "ICStudio: no project opened".to_string(),
        }
    }

    /// One line per open canvas or loaded report, printed after the headless
    /// summary so a launch with design flags proves what was opened.
    pub fn design_summary(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(canvas) = self.schematic.as_ref() {
            lines.push(format!(
                "schematic {}: {} instance(s)",
                canvas.scene.name(),
                canvas.scene.instances().len()
            ));
        }
        if let Some(canvas) = self.layout.as_ref() {
            lines.push(format!(
                "layout {}: {} shape(s)",
                canvas.scene.top(),
                canvas.scene.shapes().len()
            ));
        }
        if let Some(view) = self.waveform.as_ref() {
            lines.push(format!(
                "results {}: {} signal(s)",
                view.results().manifest().run_id,
                view.signals().len()
            ));
        }
        if let Some(run) = self.last_drc_run.as_deref() {
            lines.push(format!("drc {run}: {} marker(s)", self.markers.len()));
        }
        lines
    }

    fn status_text(&self) -> SharedString {
        match &self.snapshot {
            Some(snapshot) => snapshot.status_line().into(),
            None => "no project opened".into(),
        }
    }

    /// Status-bar description of the current selection.
    fn selection_text(&self) -> SharedString {
        let instances = self
            .schematic
            .as_ref()
            .map(|canvas| canvas.selected.len())
            .unwrap_or(0);
        if instances > 1 {
            return format!("{instances} instances selected").into();
        }
        match &self.selection {
            Some(selection) => format!("{}: {}", selection.kind.label(), selection.name).into(),
            None if instances == 1 => "1 instance selected".into(),
            None => "no selection".into(),
        }
    }

    /// Status-bar description of the solver.
    fn solver_text(&self) -> SharedString {
        match self
            .schematic
            .as_ref()
            .and_then(|canvas| canvas.simulation.as_ref())
        {
            Some(simulation) => format!("solver: {} done", simulation.analysis()).into(),
            None => "solver: idle".into(),
        }
    }
}

fn no_schematic() -> SchematicError {
    SchematicError("no editable schematic is open".to_string())
}

/// Net bound to one instance pin.
fn pin_net(schematic: &Schematic, pin: &(String, usize)) -> Result<String, String> {
    let instance = schematic
        .instances()
        .get(&pin.0)
        .ok_or_else(|| format!("instance '{}' does not exist", pin.0))?;
    instance
        .terminals()
        .get(pin.1)
        .cloned()
        .ok_or_else(|| format!("pin {} of '{}' does not exist", pin.1, pin.0))
}

/// Electrical class of a conventional net name, matched case-insensitively.
fn net_class(net: &str) -> Option<&'static str> {
    let lower = net.to_ascii_lowercase();
    match lower.as_str() {
        "0" | "gnd" | "gnd!" => Some("ground"),
        "vdd" | "vdd!" | "vcc" | "vss" | "vss!" | "vee" => Some("supply"),
        _ => None,
    }
}

/// Whether an ideal voltage source drives `net`.
fn is_driven(schematic: &Schematic, net: &str) -> bool {
    schematic.instances().values().any(|instance| {
        *instance.master() == Master::Primitive(DeviceKind::VoltageSource)
            && instance.terminals().iter().any(|terminal| terminal == net)
    })
}

/// Warning text for renaming `rename` into `keep`, or `None` when the merge is
/// electrically safe.
fn merge_warning(schematic: &Schematic, keep: &str, rename: &str) -> Option<String> {
    match (net_class(keep), net_class(rename)) {
        (Some(a), Some(b)) => Some(format!("shorting {a} net '{keep}' with {b} net '{rename}'")),
        (Some(class), None) => Some(format!("connecting net '{rename}' to {class} '{keep}'")),
        (None, Some(class)) => Some(format!("connecting net '{rename}' ({class}) to '{keep}'")),
        (None, None) if is_driven(schematic, keep) && is_driven(schematic, rename) => {
            Some(format!("merging two driven nets '{keep}' and '{rename}'"))
        }
        _ => None,
    }
}

/// Pin name of one terminal of an instance, by device convention.
fn terminal_pin_name(master: &Master, index: usize) -> String {
    let names: &[&str] = match master {
        Master::Primitive(DeviceKind::Mosfet) => &["d", "g", "s", "b"],
        Master::Primitive(DeviceKind::Resistor)
        | Master::Primitive(DeviceKind::Capacitor)
        | Master::Primitive(DeviceKind::VoltageSource) => &["p", "n"],
        _ => &[],
    };
    names
        .get(index)
        .map(|name| name.to_string())
        .unwrap_or_else(|| format!("t{index}"))
}

/// Electrical direction ERC assumes for one terminal.
///
/// The schematic IR has no per-pin directions for primitives, so this is the
/// device-class convention: a voltage source drives, a MOSFET gate receives,
/// drain/source are bidirectional, and everything else is passive.
fn erc_pin_direction(master: &Master, index: usize) -> ErcPinDirection {
    match master {
        Master::Primitive(DeviceKind::VoltageSource) => ErcPinDirection::Output,
        Master::Primitive(DeviceKind::Mosfet) => match index {
            1 => ErcPinDirection::Input,
            0 | 2 => ErcPinDirection::Bidirectional,
            _ => ErcPinDirection::Passive,
        },
        _ => ErcPinDirection::Passive,
    }
}

/// ERC input built from a schematic: one net per terminal name, a pin
/// registry with device directions, and the schematic ports.
fn erc_netlist(schematic: &Schematic) -> ErcNetlist {
    let mut nets: BTreeMap<String, Vec<Terminal>> = BTreeMap::new();
    let mut pins = PinMap::new();
    for instance in schematic.instances().values() {
        for (index, net) in instance.terminals().iter().enumerate() {
            let pin = terminal_pin_name(instance.master(), index);
            nets.entry(net.clone()).or_default().push(Terminal {
                instance: instance.name().to_string(),
                pin: pin.clone(),
            });
            if let Ok(device_pin) = DevicePin::new(
                instance.name(),
                pin,
                erc_pin_direction(instance.master(), index),
            ) {
                pins.insert(device_pin);
            }
        }
    }
    let nets = nets
        .into_iter()
        .filter_map(|(name, terminals)| ErcNet::new(name, terminals).ok())
        .collect();
    let mut netlist = ErcNetlist::new(nets, pins);
    for port in schematic.ports() {
        if let Ok(port) = Port::new(port.clone(), port.clone(), ErcPinDirection::Bidirectional) {
            netlist = netlist.with_port(port);
        }
    }
    netlist
}

/// Parses an export threshold field: blank is the per-signal midpoint
/// default (`None`); anything else must be a finite number.
fn parse_export_threshold(text: &str) -> Result<Option<f64>, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match trimmed.parse::<f64>() {
        Ok(value) if value.is_finite() => Ok(Some(value)),
        _ => Err(format!(
            "export threshold must be a finite number, found {text:?}"
        )),
    }
}

/// One safe path component: the same rule as the MCP run-id resources.
fn valid_run_id(run_id: &str) -> bool {
    !run_id.is_empty()
        && run_id.len() <= 256
        && run_id != "."
        && run_id != ".."
        && !run_id
            .chars()
            .any(|character| character == '/' || character == '\\' || character.is_control())
}

/// Reads and parses one persisted DRC report.
fn read_drc_report(root: &Path, run_id: &str) -> Result<DrcReport, DrcReportError> {
    if !valid_run_id(run_id) {
        return Err(DrcReportError::InvalidRunId(format!(
            "invalid DRC run id: {run_id}"
        )));
    }
    let path = root.join(DRC_DIRECTORY).join(run_id).join(DRC_REPORT_FILE);
    let text = std::fs::read_to_string(path)?;
    DrcReport::from_json(&text).map_err(DrcReportError::Report)
}

/// Directory holding persisted result sets under a project root.
fn results_directory(root: &Path) -> PathBuf {
    root.join(RESULTS_DIRECTORY)
}

/// Undo/redo availability of a stored layout; unreadable history is neither.
fn layout_history(root: &Path, name: &str) -> (bool, bool) {
    match LayoutStore::history_summary(root, name) {
        Ok(summary) => (summary.can_undo, summary.can_redo),
        Err(_) => (false, false),
    }
}

/// Sorted subdirectory names of `directory`; a missing directory is empty.
fn list_runs(directory: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut runs: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .collect();
    runs.sort();
    runs
}

/// Fits the whole flattened layout into the fixed canvas viewport.
fn fitted_layout_viewport(layout: &Layout) -> Viewport {
    match layout_bounds(layout, &layout.top) {
        Some(bounds) => Viewport::fit(
            bounds,
            metrics.canvas_width,
            metrics.canvas_height,
            metrics.canvas_padding,
        ),
        None => Viewport::identity(metrics.canvas_width, metrics.canvas_height),
    }
}

fn parse_u16(field: &str, text: &str) -> Result<u16, String> {
    text.trim()
        .parse::<u16>()
        .map_err(|_| format!("{field} must be an unsigned 16-bit integer, found {text:?}"))
}

/// A layer/datatype form field: typed text wins, else the layer palette pick.
fn resolve_layer(field: &str, text: &str, active: Option<u16>) -> Result<u16, String> {
    if text.trim().is_empty() {
        active.ok_or_else(|| format!("{field} is empty and no layer is selected"))
    } else {
        parse_u16(field, text)
    }
}

fn parse_i64(field: &str, text: &str) -> Result<i64, String> {
    text.trim()
        .parse::<i64>()
        .map_err(|_| format!("{field} must be a 64-bit integer, found {text:?}"))
}

fn record_error(slot: &mut Option<String>, error: SchematicError) -> SchematicError {
    *slot = Some(error.to_string());
    error
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_form(window, cx);
        self.ensure_layout_form(window, cx);
        self.ensure_symbol_form(window, cx);
        self.ensure_workspace_name(window, cx);
        self.ensure_project_path(window, cx);
        self.ensure_label_input(window, cx);
        self.ensure_marker_waiver_reason(window, cx);
        self.ensure_review_path(window, cx);
        self.ensure_multi_inputs(window, cx);
        self.ensure_waveform_inputs(window, cx);
        let focus = self.ensure_focus(cx);
        let window_size = window.bounds().size;
        self.canvas_size = (
            (f32::from(window_size.width) - self.left_dock_width() - self.right_dock_width())
                .max(metrics.canvas_width),
            (f32::from(window_size.height)
                - metrics.title_bar_height
                - metrics.menu_bar_height
                - metrics.toolbar_height
                - metrics.status_bar_height
                - self.bottom_dock_height())
            .max(metrics.canvas_height),
        );
        if self.needs_fit {
            self.needs_fit = false;
            self.fit_schematic();
        }
        let status = self.status_text();
        let project_label: SharedString = match (&self.snapshot, &self.project_root) {
            (Some(s), _) => s.name.clone().into(),
            (None, Some(p)) => format!("(no project at {})", p.display()).into(),
            (None, None) => "(no project)".into(),
        };
        let revision: SharedString = match &self.snapshot {
            Some(snapshot) => format!("rev {}", snapshot.revision.to_unsigned_string()).into(),
            None => "rev \u{2014}".into(),
        };
        let selection = self.selection_text();
        let solver = self.solver_text();
        let zoom = self.zoom_percent();
        let editable_schematic = self
            .schematic
            .as_ref()
            .is_some_and(|canvas| canvas.session.is_some());
        let drc_count = Some(self.markers.len()).filter(|count| *count > 0);
        // Undo/redo availability follows the same state the handlers use:
        // the durable layout history, or the in-memory schematic stacks.
        let (can_undo, can_redo) = match (&self.layout, &self.schematic) {
            (Some(layout), _) => (layout.can_undo, layout.can_redo),
            (None, Some(schematic)) => (
                schematic.session.is_some() && !self.schematic_undo.is_empty(),
                schematic.session.is_some() && !self.schematic_redo.is_empty(),
            ),
            _ => (false, false),
        };
        let mode = self.mode();
        let draw_tool = match (mode, self.active_canvas()) {
            (CanvasMode::Draw, ActiveCanvas::Layout) => {
                self.layout.as_ref().map(|canvas| canvas.draw_tool)
            }
            _ => None,
        };
        let breadcrumb = self.breadcrumb();
        // Commands are resolved before the body elements borrow the canvases.
        let palette_state = self.palette_open.then(|| {
            (
                self.palette_query.clone(),
                self.palette_selected,
                self.palette_entries(),
            )
        });

        let mut root = div()
            .id("workbench")
            .role(Role::Application)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(ink(palette.surface))
            .text_color(ink(palette.text))
            .text_size(gpui_kit::px(type_.body))
            .track_focus(&focus)
            .on_key_down(cx.listener(
                |this: &mut Workbench,
                 event: &KeyDownEvent,
                 window: &mut Window,
                 cx: &mut Context<Workbench>| {
                    this.handle_key_down(event, window, cx);
                },
            ))
            .child(title_bar(
                project_label.clone(),
                revision.clone(),
                breadcrumb,
            ))
            .child(menu_bar(self.open_menu, cx))
            .child(toolbar(
                ToolbarModel {
                    mode,
                    draw_tool,
                    hierarchy: self.hierarchy_mode,
                    editable_schematic,
                    can_undo,
                    can_redo,
                    drc_count,
                    zoom,
                },
                cx,
            ));

        let body = div()
            .flex()
            .flex_row()
            .flex_grow(1.0)
            .min_h(gpui_kit::px(space.zero))
            .child(dock_area(self, Dock::Left, cx))
            .child(canvas(
                CanvasPanels {
                    schematic: self.schematic.as_ref(),
                    layout: self.layout.as_ref(),
                    symbol: self.symbol.as_ref(),
                    waveform: self.waveform.as_ref(),
                    markers: &self.markers,
                    marker_selected: self.marker_selected,
                    marker_layout: self.marker_layout.as_deref(),
                    probe: self.cross_probe.as_ref(),
                    viewport: self.viewport,
                    marquee: self.marquee,
                    pending_pin: self.pending_pin.as_ref(),
                    mode,
                    measure: self.measure_start.zip(self.measure_end),
                    highlights: &self.highlights,
                    // Flight lines paint only while the probed net is still
                    // held by a highlight group (see the `probed_net` field).
                    flight_net: self
                        .probed_net
                        .as_deref()
                        .filter(|net| self.highlights.group_of(net).is_some()),
                    symbols: &self.stored.symbols,
                    waveform_vcd_path_input: self.waveform_vcd_path_input.as_ref(),
                    waveform_vcd_export_path_input: self.waveform_vcd_export_path_input.as_ref(),
                    waveform_vcd_export_threshold_input: self
                        .waveform_vcd_export_threshold_input
                        .as_ref(),
                    waveform_error: self.waveform_error.as_deref(),
                    waveform_export_error: self.waveform_export_error.as_deref(),
                    waveform_export_confirmation: self.waveform_export_confirmation.as_deref(),
                    waveform_csv_export_path_input: self.waveform_csv_export_path_input.as_ref(),
                    waveform_png_export_path_input: self.waveform_png_export_path_input.as_ref(),
                    waveform_csv_export_error: self.waveform_csv_export_error.as_deref(),
                    waveform_csv_export_confirmation: self
                        .waveform_csv_export_confirmation
                        .as_deref(),
                    waveform_png_export_error: self.waveform_png_export_error.as_deref(),
                    waveform_png_export_confirmation: self
                        .waveform_png_export_confirmation
                        .as_deref(),
                    project_open: self.project_root.is_some(),
                    wire_drag: self.wire_drag.clone(),
                    label_edit: self.label_edit.clone(),
                    label_input: self.label_input.as_ref(),
                    display_resources: self.display_resources.as_ref(),
                },
                cx,
            ))
            .child(dock_area(self, Dock::Right, cx));
        root = root.child(
            div()
                .flex()
                .flex_col()
                .flex_grow(1.0)
                .min_h(gpui_kit::px(space.zero))
                .child(body)
                .child(dock_area(self, Dock::Bottom, cx)),
        );

        let measure = self
            .measure_start
            .zip(self.measure_end)
            .map(|(start, end)| {
                SharedString::from(format!(
                    "measure: {}",
                    measure_text(start.engineering, end.engineering)
                ))
            });
        root = root.child(status_bar(StatusBarModel {
            status,
            project: project_label,
            revision,
            selection,
            solver,
            zoom,
            mode,
            hint: mode.hint(),
            measure,
        }));

        if let Some(menu) = self.open_menu {
            root = root.child(menu_dropdown(menu, cx));
        }
        if self.help_open {
            root = root.child(help_overlay(cx));
        }
        if let Some((query, selected, entries)) = &palette_state {
            root = root.child(command_palette(query, *selected, entries, cx));
        }
        root
    }
}

/// Fixed display order of the palette groups.
fn palette_group_rank(group: &str) -> usize {
    match group {
        "File" => 0,
        "Edit" => 1,
        "View" => 2,
        "Modes" => 3,
        "Simulate" => 4,
        _ => 5,
    }
}

/// Case-insensitive subsequence score.
///
/// Returns `None` when `query` is not a subsequence of `text`; otherwise a
/// score where prefix matches and adjacent runs beat scattered ones and later
/// matches lose.
fn fuzzy_score(query: &str, text: &str) -> Option<i32> {
    let haystack: Vec<char> = text.to_lowercase().chars().collect();
    let mut position = 0;
    let mut score = 0;
    let mut previous: Option<usize> = None;
    for needle in query.to_lowercase().chars().filter(|c| !c.is_whitespace()) {
        let offset = haystack[position..].iter().position(|c| *c == needle)?;
        let found = position + offset;
        score += match previous {
            Some(previous) if found == previous + 1 => 3,
            Some(_) => 1,
            None if found == 0 => 5,
            None => 2,
        };
        score -= found as i32;
        previous = Some(found);
        position = found + 1;
    }
    Some(score)
}

/// Command palette overlay: fuzzy query, grouped commands, keyboard cursor.
fn command_palette(
    query: &str,
    selected: usize,
    entries: &[MenuAction],
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let mut list = div()
        .id("command-palette-list")
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline))
        .max_h(gpui_kit::px(metrics.canvas_height))
        .overflow_y_scroll();

    if entries.is_empty() {
        list = list.child(
            Label::new("No matching commands")
                .id("command-palette-empty")
                .p(gpui_kit::px(space.md))
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        );
    }

    let mut group = "";
    for (index, action) in entries.iter().enumerate() {
        let action = *action;
        if action.group() != group {
            group = action.group();
            list = list.child(
                div()
                    .px(gpui_kit::px(space.sm))
                    .pt(gpui_kit::px(space.xs))
                    .text_size(gpui_kit::px(type_.caption))
                    .font_weight(type_.weight_semibold.into())
                    .text_color(ink(palette.muted))
                    .child(group),
            );
        }
        let active = index == selected;
        let row = div()
            .id(format!("palette-item-{}", action.slug()))
            .test_support()
            .role(Role::ListItem)
            .aria_label(action.label())
            .aria_selected(active)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .h(gpui_kit::px(metrics.row_height))
            .px(gpui_kit::px(space.sm))
            .rounded(gpui_kit::px(radii.md))
            .cursor_pointer()
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      window: &mut Window,
                      cx: &mut Context<Workbench>| {
                    this.palette_open = false;
                    this.menu_action(action, window, cx);
                    cx.notify();
                },
            ))
            .child(
                Label::new(action.label())
                    .text_size(gpui_kit::px(type_.label))
                    .text_color(ink(palette.text)),
            )
            .child(
                Label::new(action.shortcut())
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.faint)),
            );
        list = list.child(if active {
            row.bg(ink(palette.selection))
        } else {
            row.hover(|style| style.bg(ink(palette.hover)))
        });
    }

    div()
        .id("command-palette")
        .test_support()
        .role(Role::Dialog)
        .aria_label("Command palette")
        .absolute()
        .top(gpui_kit::px(space.zero))
        .left(gpui_kit::px(space.zero))
        .size_full()
        .flex()
        .items_start()
        .justify_center()
        .pt(gpui_kit::px(metrics.toolbar_height * 2.0))
        .bg(wash(palette.scrim, ds::alpha::SCRIM))
        .child(
            div()
                .id("command-palette-sheet")
                .test_support()
                .flex()
                .flex_col()
                .gap(gpui_kit::px(space.xs))
                .w(gpui_kit::px(metrics.dialog_width))
                .p(gpui_kit::px(space.sm))
                .bg(ink(palette.panel_raised))
                .border(gpui_kit::px(space.hairline))
                .border_color(ink(palette.border_strong))
                .rounded(gpui_kit::px(radii.xl))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px(gpui_kit::px(space.xs))
                        .child(
                            Label::new("Command palette")
                                .text_size(gpui_kit::px(type_.caption))
                                .text_color(ink(palette.muted)),
                        )
                        .child(chip(command_shortcut("K"), "command-palette-key", false)),
                )
                .child(
                    div()
                        .h(gpui_kit::px(metrics.field_height))
                        .px(gpui_kit::px(space.sm))
                        .flex()
                        .items_center()
                        .rounded(gpui_kit::px(radii.md))
                        .border(gpui_kit::px(space.hairline))
                        .border_color(ink(if query.is_empty() {
                            palette.border
                        } else {
                            palette.accent
                        }))
                        .child(
                            Label::new(if query.is_empty() {
                                "Type a command\u{2026}".to_string()
                            } else {
                                query.to_string()
                            })
                            .id("command-palette-query")
                            .text_size(gpui_kit::px(type_.body))
                            .text_color(ink(if query.is_empty() {
                                palette.faint
                            } else {
                                palette.text
                            })),
                        ),
                )
                .child(list)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px(gpui_kit::px(space.xs))
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(palette.faint))
                        .child("Up/Down navigate")
                        .child("Enter run")
                        .child("Esc close"),
                ),
        )
}

/// Title bar: product identity on the left, project context on the right.
fn title_bar(
    project: SharedString,
    revision: SharedString,
    breadcrumb: Vec<String>,
) -> impl IntoElement {
    let mut trail = div()
        .id("breadcrumb")
        .test_support()
        .role(Role::Navigation)
        .aria_label("Selection path")
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.xs))
        .min_w(gpui_kit::px(space.zero))
        .overflow_hidden();
    if breadcrumb.is_empty() {
        trail = trail.child(
            Label::new("no selection")
                .id("breadcrumb-empty")
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.faint)),
        );
    }
    for (index, segment) in breadcrumb.iter().enumerate() {
        if index > 0 {
            trail = trail.child(
                Label::new("/")
                    .text_size(gpui_kit::px(type_.label))
                    .text_color(ink(palette.faint)),
            );
        }
        let last = index + 1 == breadcrumb.len();
        trail = trail.child(
            Label::new(segment.clone())
                .id(format!("breadcrumb-{index}"))
                .text_size(gpui_kit::px(type_.label))
                .font_weight(if last {
                    type_.weight_semibold.into()
                } else {
                    type_.weight_normal.into()
                })
                .text_color(ink(if last { palette.text } else { palette.muted })),
        );
    }
    div()
        .id("title-bar")
        .role(Role::Banner)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .h(gpui_kit::px(metrics.title_bar_height))
        .px(gpui_kit::px(space.lg))
        .bg(ink(palette.panel))
        .border_b(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(gpui_kit::px(space.md))
                .child(
                    // Wordmark tile: a solid accent square, not a cloned logo.
                    div()
                        .w(gpui_kit::px(metrics.icon))
                        .h(gpui_kit::px(metrics.icon))
                        .rounded(gpui_kit::px(radii.sm))
                        .bg(ink(palette.accent)),
                )
                .child(
                    Label::new(APP_TITLE)
                        .id("title-app")
                        .font_weight(type_.weight_semibold.into())
                        .text_size(gpui_kit::px(type_.title)),
                )
                .child(
                    Label::new("EDA workbench")
                        .id("title-subtitle")
                        .text_color(ink(palette.muted))
                        .text_size(gpui_kit::px(type_.label)),
                ),
        )
        .child(trail)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(gpui_kit::px(space.md))
                .child(
                    Label::new(project)
                        .id("title-project")
                        .text_color(ink(palette.muted))
                        .text_size(gpui_kit::px(type_.label)),
                )
                .child(chip(revision, "title-revision", false)),
        )
}

/// One small pill of contextual text (revision, counts, solver state).
fn chip(
    text: impl Into<SharedString>,
    id: impl Into<gpui_kit::ElementId>,
    emphasised: bool,
) -> impl IntoElement {
    let text = text.into();
    div()
        .id(id.into())
        .test_support()
        .aria_label(text.clone())
        .flex()
        .items_center()
        .h(gpui_kit::px(metrics.row_height_compact))
        .px(gpui_kit::px(space.sm))
        .rounded(gpui_kit::px(radii.full))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(if emphasised {
            palette.accent
        } else {
            palette.border
        }))
        .bg(ink(if emphasised {
            palette.accent_soft
        } else {
            palette.panel_raised
        }))
        .text_size(gpui_kit::px(type_.caption))
        .text_color(ink(if emphasised {
            palette.accent
        } else {
            palette.muted
        }))
        .child(text)
}

/// Menu strip: one focusable trigger per top-level menu.
fn menu_bar(open: Option<Menu>, cx: &mut Context<Workbench>) -> impl IntoElement {
    let mut bar = div()
        .id("menu-bar")
        .role(Role::MenuBar)
        .aria_label("Application menu")
        .flex()
        .flex_row()
        .items_center()
        .h(gpui_kit::px(metrics.menu_bar_height))
        .px(gpui_kit::px(space.lg))
        .gap(gpui_kit::px(space.xs))
        .bg(ink(palette.panel))
        .border_b(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border));

    for menu in Menu::ALL {
        let is_open = open == Some(menu);
        let item = div()
            .id(menu.id())
            .test_support()
            .role(Role::Button)
            .aria_label(menu.label())
            .aria_expanded(is_open)
            .w(gpui_kit::px(metrics.menu_item_width))
            .h(gpui_kit::px(metrics.menu_bar_height - space.xs))
            .flex()
            .items_center()
            .justify_center()
            .rounded(gpui_kit::px(radii.md))
            .cursor_pointer()
            .text_size(gpui_kit::px(type_.label))
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<Workbench>| {
                    this.open_menu = if this.open_menu == Some(menu) {
                        None
                    } else {
                        Some(menu)
                    };
                    cx.notify();
                },
            ))
            .child(menu.label());
        bar = bar.child(if is_open {
            item.bg(ink(palette.accent_soft))
                .text_color(ink(palette.accent))
        } else {
            item.hover(|style| style.bg(ink(palette.hover)))
        });
    }
    bar
}

/// Dropdown of the open menu, anchored under its trigger.
fn menu_dropdown(menu: Menu, cx: &mut Context<Workbench>) -> impl IntoElement {
    let index = Menu::ALL
        .iter()
        .position(|candidate| *candidate == menu)
        .unwrap_or(0) as f32;
    let left = space.lg + index * (metrics.menu_item_width + space.xs);
    let mut panel = div()
        .id("menu-dropdown")
        .role(Role::Menu)
        .aria_label(menu.label())
        .absolute()
        .top(gpui_kit::px(
            metrics.title_bar_height + metrics.menu_bar_height,
        ))
        .left(gpui_kit::px(left))
        .w(gpui_kit::px(metrics.sidebar_width))
        .flex()
        .flex_col()
        .p(gpui_kit::px(space.xs))
        .gap(gpui_kit::px(space.hairline))
        .bg(ink(palette.panel_raised))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .rounded(gpui_kit::px(radii.lg));

    for action in menu.items() {
        let action = *action;
        panel = panel.child(
            div()
                .id(action.id())
                .test_support()
                .role(Role::MenuItem)
                .aria_label(action.label())
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .h(gpui_kit::px(metrics.row_height))
                .px(gpui_kit::px(space.sm))
                .rounded(gpui_kit::px(radii.md))
                .cursor_pointer()
                .hover(|style| style.bg(ink(palette.hover)))
                .on_click(cx.listener(
                    move |this: &mut Workbench,
                          _: &ClickEvent,
                          window: &mut Window,
                          cx: &mut Context<Workbench>| {
                        this.open_menu = None;
                        this.menu_action(action, window, cx);
                        cx.notify();
                    },
                ))
                .child(
                    Label::new(action.label())
                        .text_size(gpui_kit::px(type_.label))
                        .text_color(ink(palette.text)),
                )
                .child(
                    Label::new(action.shortcut())
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(palette.faint)),
                ),
        );
    }
    panel
}

/// Vertical hairline between toolbar groups.
fn toolbar_separator() -> impl IntoElement {
    div()
        .w(gpui_kit::px(space.hairline))
        .h(gpui_kit::px(metrics.toolbar_separator))
        .bg(ink(palette.border))
}

/// One tool-mode chip: visible state of the mode machine.
///
/// The chips use the tighter `xs` horizontal padding so the whole toolbar
/// (now including Place) still fits the compact editor window: with `sm`
/// padding the added Place chip pushed the zoom controls past the right
/// edge of the scrollable toolbar strip.
fn mode_button(mode: CanvasMode, active: bool, cx: &mut Context<Workbench>) -> impl IntoElement {
    let item = div()
        .id(mode.id())
        .test_support()
        .role(Role::Button)
        .aria_label(format!("{} mode", mode.label()))
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .items_center()
        .h(gpui_kit::px(metrics.toolbar_control_height))
        .px(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.md))
        .border(gpui_kit::px(space.hairline))
        .cursor_pointer()
        .text_size(gpui_kit::px(type_.label))
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  window: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.menu_action(mode.action(), window, cx);
                this.focus_shell(window, cx);
                cx.notify();
            },
        ))
        .child(mode.label());
    if active {
        item.bg(ink(palette.accent_soft))
            .border_color(ink(palette.accent))
            .text_color(ink(palette.accent))
            .font_weight(type_.weight_semibold.into())
    } else {
        item.border_color(ink(palette.border))
            .text_color(ink(palette.muted))
            .hover(|style| style.bg(ink(palette.hover)))
    }
}

/// One Draw sub-tool chip: visible state of the Draw tool machine.
fn draw_tool_button(tool: DrawTool, active: bool, cx: &mut Context<Workbench>) -> impl IntoElement {
    let item = div()
        .id(tool.id())
        .test_support()
        .role(Role::Button)
        .aria_label(format!("{} draw tool", tool.label()))
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .items_center()
        .h(gpui_kit::px(metrics.toolbar_control_height))
        .px(gpui_kit::px(space.sm))
        .rounded(gpui_kit::px(radii.md))
        .border(gpui_kit::px(space.hairline))
        .cursor_pointer()
        .text_size(gpui_kit::px(type_.label))
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  window: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.set_draw_tool(tool);
                this.focus_shell(window, cx);
                cx.notify();
            },
        ))
        .child(tool.label());
    if active {
        item.bg(ink(palette.accent_soft))
            .border_color(ink(palette.accent))
            .text_color(ink(palette.accent))
            .font_weight(type_.weight_semibold.into())
    } else {
        item.border_color(ink(palette.border))
            .text_color(ink(palette.muted))
            .hover(|style| style.bg(ink(palette.hover)))
    }
}

/// Values the toolbar renders, gathered before the body borrows the canvases.
struct ToolbarModel {
    mode: CanvasMode,
    /// Active Draw sub-tool on the layout canvas, when Draw is showing.
    draw_tool: Option<DrawTool>,
    hierarchy: HierarchyMode,
    editable_schematic: bool,
    can_undo: bool,
    can_redo: bool,
    drc_count: Option<usize>,
    zoom: u32,
}

/// Action toolbar: grouped modes, project, edit, simulate, marker, palette, and
/// zoom commands. Every action control is a real gpui-kit [`Button`].
fn toolbar(model: ToolbarModel, cx: &mut Context<Workbench>) -> impl IntoElement {
    let ToolbarModel {
        mode,
        draw_tool,
        hierarchy,
        editable_schematic,
        can_undo,
        can_redo,
        drc_count,
        zoom,
    } = model;
    let drc_label = match drc_count {
        Some(count) => format!("DRC {count}"),
        None => "DRC \u{2014}".to_string(),
    };
    let mut bar = div()
        .id("toolbar")
        .test_support()
        .role(Role::Toolbar)
        .aria_label("Workbench actions")
        .flex()
        .flex_row()
        .items_center()
        .h(gpui_kit::px(metrics.toolbar_height))
        .px(gpui_kit::px(space.md))
        .gap(gpui_kit::px(space.xs))
        .overflow_x_scroll()
        .bg(ink(palette.panel))
        .border_b(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border));

    // Tool-mode group: the visible state of the mode machine.
    for candidate in CanvasMode::ALL {
        bar = bar.child(mode_button(candidate, candidate == mode, cx));
    }
    // Draw sub-tools appear only while Draw is the active layout tool.
    if let Some(active_tool) = draw_tool {
        bar = bar.child(toolbar_separator());
        for candidate in DrawTool::ALL {
            bar = bar.child(draw_tool_button(candidate, candidate == active_tool, cx));
        }
        bar = bar.child(toolbar_separator());
    }
    bar = bar
        .child(
            div()
                .id("hierarchy-mode-toggle")
                .test_support()
                .role(Role::Button)
                .aria_label(format!("Hierarchy selection: {}", hierarchy.label()))
                .tab_index(0)
                .flex()
                .items_center()
                .h(gpui_kit::px(metrics.toolbar_control_height))
                .px(gpui_kit::px(space.sm))
                .rounded(gpui_kit::px(radii.md))
                .border(gpui_kit::px(space.hairline))
                .border_color(ink(if hierarchy == HierarchyMode::TopLevel {
                    palette.accent
                } else {
                    palette.border
                }))
                .cursor_pointer()
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(if hierarchy == HierarchyMode::TopLevel {
                    palette.accent
                } else {
                    palette.muted
                }))
                .hover(|style| style.bg(ink(palette.hover)))
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.hierarchy_mode = this.hierarchy_mode.toggled();
                        this.focus_shell(window, cx);
                        cx.notify();
                    },
                ))
                .child(format!("Hier: {}", hierarchy.label())),
        )
        .child(toolbar_separator());

    // Palette and help stay near the left so a narrow window never clips the
    // only way to reach the command palette or the shortcut sheet.
    bar = bar
        .child(
            Button::new("command-palette-toggle")
                .label("Commands")
                .compact()
                .tooltip(format!("Command palette ({})", command_shortcut("K")))
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.open_palette();
                        this.focus_shell(window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(
            Button::new("help-toggle")
                .label("?")
                .compact()
                .tooltip("Keyboard shortcuts")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.help_open = !this.help_open;
                        cx.notify();
                    },
                )),
        )
        .child(toolbar_separator());

    // Project group.
    bar = bar
        .child(
            Button::new("open-project")
                .label("Open")
                .compact()
                .tooltip("Open a project")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.menu_action(MenuAction::OpenProject, window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(toolbar_separator())
        // Edit group.
        .child(
            Button::new("toolbar-undo")
                .label("Undo")
                .compact()
                .tooltip("Undo the last committed edit")
                .disabled(!can_undo)
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.undo();
                        cx.notify();
                    },
                )),
        )
        .child(
            Button::new("toolbar-redo")
                .label("Redo")
                .compact()
                .tooltip("Redo the next committed edit")
                .disabled(!can_redo)
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.redo();
                        cx.notify();
                    },
                )),
        )
        .child(toolbar_separator())
        // Simulate group.
        .child(
            Button::new("toolbar-simulate")
                .label("Simulate")
                .compact()
                .tooltip("Run the opened schematic")
                .disabled(!editable_schematic)
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.menu_action(MenuAction::Simulate, window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(
            Button::new("toolbar-check")
                .label("Check")
                .compact()
                .tooltip("Run electrical rule checks on the opened schematic")
                .disabled(!editable_schematic)
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.check_open_schematic();
                        cx.notify();
                    },
                )),
        )
        .child(toolbar_separator())
        // Marker group.
        .child(
            Button::new("toolbar-drc")
                .label(drc_label)
                .compact()
                .tooltip("Show DRC markers")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.workspace.activate(PanelKind::Markers);
                        cx.notify();
                    },
                )),
        )
        .child(
            // No LVS report is loaded by this shell yet, so this is state,
            // not a button that would pretend to do something.
            div()
                .id("toolbar-lvs")
                .test_support()
                .role(Role::Status)
                .aria_label("LVS: no report loaded")
                .flex()
                .items_center()
                .h(gpui_kit::px(metrics.row_height))
                .px(gpui_kit::px(space.sm))
                .rounded(gpui_kit::px(radii.md))
                .border(gpui_kit::px(space.hairline))
                .border_color(ink(palette.border))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.faint))
                .child("LVS \u{2014}"),
        )
        .child(toolbar_separator());

    // Device palette.
    bar = bar.child(
        div()
            .id("device-palette")
            .role(Role::Toolbar)
            .aria_label("Device palette")
            .flex()
            .flex_row()
            .items_center()
            .gap(gpui_kit::px(space.hairline))
            .child(
                Label::new("Place")
                    .id("palette-label")
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.muted))
                    .pr(gpui_kit::px(space.xs)),
            ),
    );
    for device in DevicePalette::ALL {
        bar = bar.child(
            Button::new(device.id())
                .label(device.glyph())
                .compact()
                .tooltip(device.label())
                .disabled(!editable_schematic)
                .on_click(cx.listener(
                    move |this: &mut Workbench,
                          _: &ClickEvent,
                          _: &mut Window,
                          cx: &mut Context<Workbench>| {
                        this.place_device(device);
                        cx.notify();
                    },
                )),
        );
    }
    if !editable_schematic {
        bar = bar.child(
            Label::new("no editable schematic")
                .id("palette-hint")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.faint))
                .pl(gpui_kit::px(space.xs)),
        );
    }

    // Right side: zoom and help.
    bar = bar
        .child(div().flex_grow(1.0))
        .child(
            Button::new("zoom-out")
                .label("\u{2212}")
                .compact()
                .tooltip("Zoom out")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.zoom(1.0 / ds::zoom::STEP);
                        cx.notify();
                    },
                )),
        )
        .child(
            Label::new(format!("{zoom}%"))
                .id("toolbar-zoom")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
        )
        .child(
            Button::new("zoom-in")
                .label("+")
                .compact()
                .tooltip("Zoom in")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.zoom(ds::zoom::STEP);
                        cx.notify();
                    },
                )),
        )
        .child(
            Button::new("zoom-fit")
                .label("Fit")
                .compact()
                .tooltip("Fit the design to the canvas")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.zoom_fit();
                        cx.notify();
                    },
                )),
        );
    bar
}

/// Everything the bottom status bar shows.
struct StatusBarModel {
    status: SharedString,
    project: SharedString,
    revision: SharedString,
    selection: SharedString,
    solver: SharedString,
    zoom: u32,
    mode: CanvasMode,
    hint: &'static str,
    measure: Option<SharedString>,
}

/// Bottom status bar: document status, mode, project, revision, selection,
/// solver, and the canvas zoom percentage.
fn status_bar(model: StatusBarModel) -> impl IntoElement {
    let StatusBarModel {
        status,
        project,
        revision,
        selection,
        solver,
        zoom,
        mode,
        hint,
        measure,
    } = model;
    let mut left = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.md))
        .flex_grow(1.0)
        .min_w(gpui_kit::px(space.zero))
        .child(
            div()
                .id("status")
                .role(Role::Status)
                .test_support()
                .aria_label(status.clone())
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted))
                .child(status),
        )
        .child(
            Label::new(format!("mode: {}", mode.label()))
                .id("status-mode")
                .text_size(gpui_kit::px(type_.label))
                .font_weight(type_.weight_semibold.into())
                .text_color(ink(palette.accent)),
        )
        .child(
            Label::new(hint)
                .id("status-mode-hint")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
        );
    if let Some(measure) = measure {
        left = left.child(
            Label::new(measure)
                .id("status-measure")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.warning)),
        );
    }
    div()
        .id("status-bar")
        .test_support()
        .role(Role::ContentInfo)
        .aria_label("Status bar")
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .h(gpui_kit::px(metrics.status_bar_height))
        .px(gpui_kit::px(space.md))
        .gap(gpui_kit::px(space.md))
        .bg(ink(palette.panel))
        .border_t(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .child(left)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(gpui_kit::px(space.md))
                .child(status_item("status-project", project))
                .child(status_divider())
                .child(status_item("status-revision", revision))
                .child(status_divider())
                .child(status_item("status-selection", selection))
                .child(status_divider())
                .child(status_item("status-solver", solver))
                .child(status_divider())
                .child(status_item("status-zoom", format!("zoom {zoom}%"))),
        )
}

/// One labelled status-bar figure.
fn status_item(id: &'static str, text: impl Into<SharedString>) -> impl IntoElement {
    Label::new(text)
        .id(id)
        .text_size(gpui_kit::px(type_.label))
        .text_color(ink(palette.muted))
}

/// Short rule between status-bar figures.
fn status_divider() -> impl IntoElement {
    div()
        .w(gpui_kit::px(space.hairline))
        .h(gpui_kit::px(space.md))
        .bg(ink(palette.border))
}

/// Small empty-state block with a title and a helpful sentence.
fn empty_state(id: &'static str, title: &'static str, detail: &'static str) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label(format!("{title}. {detail}"))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(gpui_kit::px(space.sm))
        .size_full()
        .child(
            div()
                .w(gpui_kit::px(metrics.palette_button))
                .h(gpui_kit::px(metrics.palette_button))
                .rounded(gpui_kit::px(radii.lg))
                .border(gpui_kit::px(space.hairline))
                .border_color(ink(palette.border_strong))
                .bg(ink(palette.panel)),
        )
        .child(
            Label::new(title)
                .font_weight(type_.weight_semibold.into())
                .text_size(gpui_kit::px(type_.title))
                .text_color(ink(palette.text)),
        )
        .child(
            Label::new(detail)
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        )
}

/// Modal keyboard-shortcut sheet.
fn help_overlay(cx: &mut Context<Workbench>) -> impl IntoElement {
    let shortcuts: [(String, &str); 14] = [
        (command_shortcut("K"), "Command palette"),
        ("+ / \u{2212}".to_string(), "Zoom in / out"),
        ("0".to_string(), "Fit design to view"),
        (
            "Arrow keys".to_string(),
            "Pan canvas / nudge selected shape",
        ),
        ("n".to_string(), "Probe mode"),
        ("0-7".to_string(), "Highlight group while probing"),
        (delete_shortcut().to_string(), "Delete selection"),
        (
            format!(
                "{} / {}",
                command_shortcut("Z"),
                shift_command_shortcut("Z")
            ),
            "Undo / redo",
        ),
        (command_shortcut("\u{21A9}"), "Run operating point"),
        (
            "a / b / x / s".to_string(),
            "Waveform cursor A / B, shared X, snap",
        ),
        (
            "\u{2190} / \u{2192}".to_string(),
            "Waveform: nudge cursor (Shift = 10)",
        ),
        ("m".to_string(), "Waveform: next measurement template"),
        (
            "Esc".to_string(),
            "Cancel gesture, leave tool, clear selection",
        ),
        ("?".to_string(), "Toggle this sheet"),
    ];
    let mut rows = div().flex().flex_col().gap(gpui_kit::px(space.xs));
    for (index, (keys, description)) in shortcuts.into_iter().enumerate() {
        rows = rows.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(gpui_kit::px(space.lg))
                .h(gpui_kit::px(metrics.row_height))
                .child(
                    Label::new(description)
                        .text_size(gpui_kit::px(type_.label))
                        .text_color(ink(palette.text)),
                )
                .child(chip(keys, format!("help-key-{index}"), true)),
        );
    }

    div()
        .id("help-overlay")
        .test_support()
        .role(Role::Dialog)
        .aria_label("Keyboard shortcuts")
        .absolute()
        .top(gpui_kit::px(space.zero))
        .left(gpui_kit::px(space.zero))
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(wash(palette.scrim, ds::alpha::SCRIM))
        .child(
            div()
                .id("help-sheet")
                .test_support()
                .flex()
                .flex_col()
                .gap(gpui_kit::px(space.md))
                .w(gpui_kit::px(metrics.dialog_width))
                .p(gpui_kit::px(space.xl))
                .bg(ink(palette.panel_raised))
                .border(gpui_kit::px(space.hairline))
                .border_color(ink(palette.border_strong))
                .rounded(gpui_kit::px(radii.xl))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            Label::new("Keyboard shortcuts")
                                .font_weight(type_.weight_semibold.into())
                                .text_size(gpui_kit::px(type_.heading)),
                        )
                        .child(Button::new("help-close").label("Close").compact().on_click(
                            cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    this.help_open = false;
                                    cx.notify();
                                },
                            ),
                        )),
                )
                .child(rows),
        )
}

/// Borrowed state the Hierarchy panel renders.
struct HierarchyPanels<'a> {
    snapshot: Option<&'a ProjectSnapshot>,
    selection: Option<&'a Selection>,
    layout: Option<&'a LayoutCanvas>,
    stored: &'a StoredDesigns,
    view_links: &'a ViewLinks,
    view_link_error: Option<&'a str>,
    current_design: Option<&'a (LinkKind, String)>,
    project_path: Option<&'a Entity<InputState>>,
    /// Explicitly loaded display resources naming and colouring the LSW.
    display_resources: Option<&'a DisplayResources>,
    /// Last display-resources load or restore error, shown in the LSW.
    display_error: Option<&'a str>,
}

/// Hierarchy panel content: the project tree (libraries -> cells -> views)
/// plus the open layout's cell tree, in `BTreeMap` (lexicographic) then walk
/// order so rows are deterministic.
fn hierarchy_panel(panels: HierarchyPanels<'_>, cx: &mut Context<Workbench>) -> gpui_kit::Div {
    let HierarchyPanels {
        snapshot,
        selection,
        layout,
        stored,
        view_links,
        view_link_error,
        current_design,
        project_path,
        display_resources,
        display_error,
    } = panels;
    let mut content = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .child(section_header("Project"));

    if let Some(error) = view_link_error {
        content = content.child(
            Label::new(format!("view links: {error}"))
                .id("hierarchy-view-links-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }

    match snapshot {
        Some(snapshot) => {
            let counts = snapshot.hierarchy_counts();
            content = content.child(
                Label::new(format!(
                    "{} libraries \u{00b7} {} cells \u{00b7} {} views",
                    counts.libraries, counts.cells, counts.views
                ))
                .id("hierarchy-counts")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
            );
            content = content.child(stored_designs_section(stored, cx));

            let is_selected = |kind: SelectionKind, id: ObjectId| {
                selection.is_some_and(|s| s.kind == kind && s.id == id)
            };

            for library in snapshot.libraries.values() {
                content = content.child(hierarchy_row(
                    cx,
                    Selection {
                        kind: SelectionKind::Library,
                        name: library.name.clone(),
                        path: library.name.clone(),
                        id: library.id,
                    },
                    library.name.clone(),
                    0,
                    is_selected(SelectionKind::Library, library.id),
                ));
                for cell in library.cells.values() {
                    content = content.child(hierarchy_row(
                        cx,
                        Selection {
                            kind: SelectionKind::Cell,
                            name: cell.name.clone(),
                            path: format!("{}/{}", library.name, cell.name),
                            id: cell.id,
                        },
                        format!("{}/{}", library.name, cell.name),
                        1,
                        is_selected(SelectionKind::Cell, cell.id),
                    ));
                    for view in cell.views.values() {
                        let view_selected = is_selected(SelectionKind::View, view.id);
                        content = content.child(hierarchy_row(
                            cx,
                            Selection {
                                kind: SelectionKind::View,
                                name: view.name.clone(),
                                path: format!("{}/{}/{}", library.name, cell.name, view.name),
                                id: view.id,
                            },
                            format!("{}/{}/{}", library.name, cell.name, view.name),
                            2,
                            view_selected,
                        ));
                        if let Some(link) = view_links.get(&library.name, &cell.name, &view.name) {
                            content = content.child(view_link_row(
                                cx,
                                &library.name,
                                &cell.name,
                                &view.name,
                                view.id,
                                link,
                            ));
                        }
                        if view_selected && let Some(current) = current_design {
                            content = content.child(link_current_controls(cx, current));
                        }
                    }
                }
            }
        }
        None => {
            content = content.child(stored_designs_section(stored, cx));
            content = content.child(empty_state(
                "sidebar-hierarchy-empty",
                "No project open",
                "Open a project to browse its libraries, cells, and views.",
            ));
        }
    }

    if let Some(layout) = layout {
        content = content.child(layout_tree(layout, display_resources, display_error, cx));
    }

    // Typed project-root picker: this gpui-kit version has no native file
    // dialog, so Open reveals this field and the button applies its path.
    content = content.child(section_header("Open project"));
    if let Some(state) = project_path {
        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap(gpui_kit::px(space.xs))
                .child(
                    div()
                        .h(gpui_kit::px(metrics.field_height))
                        .child(Input::new(state).id("open-project-path").aria_label("Project root path")),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(gpui_kit::px(space.xs))
                        .child(
                            Button::new("open-project-apply")
                                .label("Open")
                                .compact()
                                .tooltip("Open the typed project root")
                                .on_click(cx.listener(
                                    |this: &mut Workbench,
                                     _: &ClickEvent,
                                     window: &mut Window,
                                     cx: &mut Context<Workbench>| {
                                        this.open_project_path(window, cx);
                                        cx.notify();
                                    },
                                )),
                        )
                        .child(
                            Label::new("typed path \u{00b7} no native dialog")
                                .id("open-project-hint")
                                .text_size(gpui_kit::px(type_.caption))
                                .text_color(ink(palette.faint)),
                        ),
                ),
        );
    }
    content
}

/// Stored design files beside the project DB: listed by name, opened on click.
fn stored_designs_section(stored: &StoredDesigns, cx: &mut Context<Workbench>) -> gpui_kit::Div {
    let mut section = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline))
        .child(section_header("Stored designs"));
    if stored.is_empty() {
        section = section.child(
            Label::new("no stored schematics, layouts, symbols, results, or DRC runs")
                .id("hierarchy-stored-empty")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.faint)),
        );
        return section;
    }
    section = section.child(
        Label::new(format!("{} stored design file(s)", stored.total()))
            .id("hierarchy-stored-counts")
            .text_size(gpui_kit::px(type_.caption))
            .text_color(ink(palette.muted)),
    );
    for kind in StoredKind::ALL {
        for name in kind.names(stored) {
            section = section.child(stored_row(cx, kind, name));
        }
    }
    if let Some(error) = stored.error.as_deref() {
        section = section.child(
            Label::new(format!("stored designs: {error}"))
                .id("hierarchy-stored-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    section
}

/// The linked stored design shown under its view row, plus its Unlink
/// button. Clicking the design row selects the view and opens the design
/// in the editor for its kind; Unlink clears the link (persisted through
/// [`ViewLinks::save`] before the in-memory links change).
fn view_link_row(
    cx: &mut Context<Workbench>,
    library: &str,
    cell: &str,
    view: &str,
    view_id: ObjectId,
    link: &ViewLink,
) -> impl IntoElement {
    let path = format!("{library}/{cell}/{view}");
    let row_id = format!("hierarchy-view-link-{path}");
    let kind = link.kind;
    let name = link.name.clone();
    let click_selection = Selection {
        kind: SelectionKind::View,
        name: view.to_string(),
        path: path.clone(),
        id: view_id,
    };
    let click_name = name.clone();
    let linked_row = div()
        .id(row_id.clone())
        .test_support()
        .role(Role::TreeItem)
        .aria_label(format!("linked {} {name}", kind.as_str()))
        .tab_index(0)
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  _: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.selection = Some(click_selection.clone());
                this.open_linked_design(kind, &click_name);
                cx.notify();
            },
        ))
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.sm))
        .h(gpui_kit::px(metrics.row_height))
        .pl(gpui_kit::px(space.xs + 3.0 * space.lg))
        .pr(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.md))
        .cursor_pointer()
        .hover(|style| style.bg(ink(palette.hover)))
        .child(
            div()
                .w(gpui_kit::px(space.xs))
                .h(gpui_kit::px(space.xs))
                .rounded(gpui_kit::px(radii.sm))
                .bg(ink(match kind {
                    LinkKind::Schematic => palette.accent,
                    LinkKind::Layout => palette.success,
                    LinkKind::Symbol => palette.pin,
                })),
        )
        .child(
            Label::new(format!("{} {}", kind.as_str(), link.name))
                .id(format!("{row_id}-label"))
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.text)),
        );

    let unlink_library = library.to_string();
    let unlink_cell = cell.to_string();
    let unlink_view = view.to_string();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.xs))
        .child(linked_row)
        .child(
            Button::new(format!("hierarchy-view-unlink-{path}"))
                .label("Unlink")
                .compact()
                .tooltip(format!("Remove the link for '{path}'"))
                .accessibility_label(format!("Unlink {path}"))
                .on_click(cx.listener(
                    move |this: &mut Workbench,
                          _: &ClickEvent,
                          _: &mut Window,
                          cx: &mut Context<Workbench>| {
                        this.unlink_view(&unlink_library, &unlink_cell, &unlink_view);
                        cx.notify();
                    },
                )),
        )
}

/// "Link current design" control shown under the selected view row while
/// a schematic, layout, or symbol is open. The button links that open
/// design to the selected view (kind-checked in
/// [`Workbench::link_current_design`]); the label beside it names the
/// current design.
fn link_current_controls(
    cx: &mut Context<Workbench>,
    current: &(LinkKind, String),
) -> impl IntoElement {
    let (kind, name) = current;
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.xs))
        .pl(gpui_kit::px(space.xs + 3.0 * space.lg))
        .pr(gpui_kit::px(space.xs))
        .child(
            Button::new("hierarchy-link-current-design")
                .label("Link current design")
                .compact()
                .tooltip("Link the open design to the selected view")
                .accessibility_label("Link current design")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.link_current_design();
                        cx.notify();
                    },
                )),
        )
        .child(
            Label::new(format!("current: {} {name}", kind.as_str()))
                .id("hierarchy-link-current-design-name")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
        )
}

/// One stored design file row; clicking opens it on the matching canvas.
fn stored_row(cx: &mut Context<Workbench>, kind: StoredKind, name: &str) -> impl IntoElement {
    let name_owned = name.to_string();
    div()
        .id(format!("hierarchy-{}-{name}", kind.id_prefix()))
        .test_support()
        .role(Role::TreeItem)
        .aria_label(format!("{} {name}", kind.label()))
        .tab_index(0)
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  _: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.open_stored(kind, &name_owned);
                cx.notify();
            },
        ))
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.sm))
        .h(gpui_kit::px(metrics.row_height))
        .pl(gpui_kit::px(space.xs))
        .pr(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.md))
        .cursor_pointer()
        .hover(|style| style.bg(ink(palette.hover)))
        .child(
            div()
                .w(gpui_kit::px(space.xs))
                .h(gpui_kit::px(space.xs))
                .rounded(gpui_kit::px(radii.sm))
                .bg(ink(match kind {
                    StoredKind::Schematic => palette.accent,
                    StoredKind::Layout => palette.success,
                    StoredKind::Symbol => palette.pin,
                    StoredKind::Results => palette.wire,
                    StoredKind::Drc => palette.marker,
                })),
        )
        .child(
            Label::new(format!("{} {name}", kind.label()))
                .id(format!("hierarchy-{}-{name}-label", kind.id_prefix()))
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.text)),
        )
}

/// Which waveform surface a VCD import control belongs to; only the element
/// ids and the field it reads differ between the two surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VcdImportSource {
    /// The Signals sidebar panel (available before any results load).
    Signals,
    /// The centre waveform panel below the plot.
    WaveformPanel,
}

impl VcdImportSource {
    /// Stable id of the typed VCD path field.
    fn input_id(self) -> &'static str {
        match self {
            VcdImportSource::Signals => "vcd-path-input",
            VcdImportSource::WaveformPanel => "waveform-vcd-path-input",
        }
    }

    /// Stable id of the Import button.
    fn button_id(self) -> &'static str {
        match self {
            VcdImportSource::Signals => "vcd-import-button",
            VcdImportSource::WaveformPanel => "waveform-vcd-import-button",
        }
    }

    /// Stable id of the `error: <message>` label.
    fn error_id(self) -> &'static str {
        match self {
            VcdImportSource::Signals => "vcd-error",
            VcdImportSource::WaveformPanel => "waveform-vcd-error",
        }
    }

    /// Stable id of the typed-path/no-dialog hint.
    fn hint_id(self) -> &'static str {
        match self {
            VcdImportSource::Signals => "vcd-import-hint",
            VcdImportSource::WaveformPanel => "waveform-vcd-hint",
        }
    }

    /// Stable id of the automatic-persist hint.
    fn persist_hint_id(self) -> &'static str {
        match self {
            VcdImportSource::Signals => "vcd-persist-hint",
            VcdImportSource::WaveformPanel => "waveform-vcd-persist-hint",
        }
    }
}

/// Typed VCD path plus Import button for one waveform surface.
///
/// This gpui-kit version has no native file-dialog API, so the user types a
/// path and the button applies it (like the Hierarchy project picker). The
/// hint documents the automatic persist choice: with a project open the
/// import is stored under `.icstudio/results/<runId>/`; without one nothing
/// is written. A failed import renders `error: <message>` here and leaves
/// the previous waveform view unchanged.
fn vcd_import_controls(
    input: Option<&Entity<InputState>>,
    error: Option<&str>,
    project_open: bool,
    source: VcdImportSource,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let mut controls = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .child(section_header("Import VCD"));
    if let Some(state) = input {
        controls = controls.child(
            div().h(gpui_kit::px(metrics.field_height)).child(
                Input::new(state)
                    .id(source.input_id())
                    .aria_label("VCD file path"),
            ),
        );
    }
    controls = controls.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(gpui_kit::px(space.xs))
            .child(
                Button::new(source.button_id())
                    .label("Import VCD")
                    .compact()
                    .tooltip("Import the typed VCD path")
                    .accessibility_label("Import VCD")
                    .on_click(cx.listener(
                        move |this: &mut Workbench,
                              _: &ClickEvent,
                              _: &mut Window,
                              cx: &mut Context<Workbench>| {
                            match source {
                                VcdImportSource::Signals => this.apply_vcd_import(cx),
                                VcdImportSource::WaveformPanel => {
                                    this.apply_waveform_vcd_import(cx)
                                }
                            }
                        },
                    )),
            )
            .child(
                Label::new("typed path \u{00b7} no native dialog")
                    .id(source.hint_id())
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.faint)),
            ),
    );
    controls = controls.child(
        Label::new(if project_open {
            "auto-saves under .icstudio/results/<runId>/ when a project is open"
        } else {
            "open a project to auto-save under .icstudio/results/<runId>/"
        })
        .id(source.persist_hint_id())
        .text_size(gpui_kit::px(type_.caption))
        .text_color(ink(palette.faint)),
    );
    if let Some(error) = error {
        controls = controls.child(
            Label::new(format!("error: {error}"))
                .id(source.error_id())
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    controls
}

/// Which waveform surface a VCD export control belongs to; only the element
/// ids and the fields it reads differ between the two surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VcdExportSource {
    /// The Signals sidebar panel.
    Signals,
    /// The centre waveform panel below the plot.
    WaveformPanel,
}

impl VcdExportSource {
    /// Stable id of the typed VCD export path field.
    fn input_id(self) -> &'static str {
        match self {
            VcdExportSource::Signals => "vcd-export-path-input",
            VcdExportSource::WaveformPanel => "waveform-vcd-export-path-input",
        }
    }

    /// Stable id of the typed export threshold field.
    fn threshold_id(self) -> &'static str {
        match self {
            VcdExportSource::Signals => "vcd-export-threshold-input",
            VcdExportSource::WaveformPanel => "waveform-vcd-export-threshold-input",
        }
    }

    /// Stable id of the Export button.
    fn button_id(self) -> &'static str {
        match self {
            VcdExportSource::Signals => "vcd-export-button",
            VcdExportSource::WaveformPanel => "waveform-vcd-export-button",
        }
    }

    /// Stable id of the `error: <message>` label.
    fn error_id(self) -> &'static str {
        match self {
            VcdExportSource::Signals => "vcd-export-error",
            VcdExportSource::WaveformPanel => "waveform-vcd-export-error",
        }
    }

    /// Stable id of the confirmation label (path + signal count).
    fn confirmation_id(self) -> &'static str {
        match self {
            VcdExportSource::Signals => "vcd-export-confirmation",
            VcdExportSource::WaveformPanel => "waveform-vcd-export-confirmation",
        }
    }

    /// Stable id of the typed-path hint.
    fn hint_id(self) -> &'static str {
        match self {
            VcdExportSource::Signals => "vcd-export-hint",
            VcdExportSource::WaveformPanel => "waveform-vcd-export-hint",
        }
    }
}

/// Typed VCD export path (plus optional threshold) and Export button for one
/// waveform surface.
///
/// Digitization follows [`float_signals_to_vcd_trace`](icstudio_results::float_signals_to_vcd_trace):
/// a blank threshold field uses each signal's midpoint, a typed value
/// applies to every signal. A successful export shows its path and signal
/// count as a confirmation; a failure renders `error: <message>` here and
/// leaves the waveform view unchanged.
fn vcd_export_controls(
    path: Option<&Entity<InputState>>,
    threshold: Option<&Entity<InputState>>,
    error: Option<&str>,
    confirmation: Option<&str>,
    has_results: bool,
    source: VcdExportSource,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let mut controls = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .child(section_header("Export VCD"));
    if let Some(state) = path {
        controls = controls.child(
            div().h(gpui_kit::px(metrics.field_height)).child(
                Input::new(state)
                    .id(source.input_id())
                    .aria_label("VCD export path"),
            ),
        );
    }
    if let Some(state) = threshold {
        controls = controls.child(
            div().h(gpui_kit::px(metrics.field_height)).child(
                Input::new(state)
                    .id(source.threshold_id())
                    .aria_label("VCD export threshold (blank for per-signal midpoint)"),
            ),
        );
    }
    controls = controls.child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(gpui_kit::px(space.xs))
            .child(
                Button::new(source.button_id())
                    .label("Export VCD")
                    .compact()
                    .tooltip("Export the current results to the typed VCD path")
                    .accessibility_label("Export VCD")
                    .disabled(!has_results)
                    .on_click(cx.listener(
                        move |this: &mut Workbench,
                              _: &ClickEvent,
                              _: &mut Window,
                              cx: &mut Context<Workbench>| {
                            match source {
                                VcdExportSource::Signals => this.apply_vcd_export(cx),
                                VcdExportSource::WaveformPanel => {
                                    this.apply_waveform_vcd_export(cx)
                                }
                            }
                        },
                    )),
            )
            .child(
                Label::new("typed path \u{00b7} threshold optional")
                    .id(source.hint_id())
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.faint)),
            ),
    );
    controls = controls.child(
        Label::new("blank threshold: per-signal min/max midpoint; NaN becomes x")
            .id(format!("{}-threshold-hint", source.hint_id()))
            .text_size(gpui_kit::px(type_.caption))
            .text_color(ink(palette.faint)),
    );
    if let Some(confirmation) = confirmation {
        controls = controls.child(
            Label::new(confirmation.to_string())
                .id(source.confirmation_id())
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.success)),
        );
    }
    if let Some(error) = error {
        controls = controls.child(
            Label::new(format!("error: {error}"))
                .id(source.error_id())
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    controls
}

/// Typed CSV and PNG export paths and buttons for the centre waveform
/// panel, in one compact row above the VCD import/export controls.
///
/// Keeping both paths and buttons on a single row (rather than two stacked
/// sections) preserves the plot-first panel height: the plot, cursor
/// controls, and these export controls stay inside the canvas, with the
/// taller VCD sections below them. CSV rendering follows
/// [`write_csv`](icstudio_results::write_csv) and PNG rendering follows
/// [`rasterize_waveform`](icstudio_results::rasterize_waveform) plus
/// [`write_png`](icstudio_results::write_png) at the plot size. A
/// successful export shows its path and signal count as a confirmation; a
/// failure renders `error: <message>` here and leaves the waveform view
/// unchanged.
fn waveform_csv_png_export_controls(
    csv_path: Option<&Entity<InputState>>,
    png_path: Option<&Entity<InputState>>,
    csv_error: Option<&str>,
    csv_confirmation: Option<&str>,
    png_error: Option<&str>,
    png_confirmation: Option<&str>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(gpui_kit::px(space.xs));
    if let Some(state) = csv_path {
        row = row.child(
            div()
                .w(gpui_kit::px(metrics.signal_column))
                .h(gpui_kit::px(metrics.field_height))
                .child(
                    Input::new(state)
                        .id("waveform-csv-export-path-input")
                        .aria_label("CSV export path"),
                ),
        );
    }
    row = row.child(
        Button::new("waveform-csv-export-button")
            .label("Export CSV")
            .compact()
            .tooltip("Export the current results to the typed CSV path")
            .accessibility_label("Export CSV")
            .on_click(cx.listener(
                |this: &mut Workbench,
                 _: &ClickEvent,
                 _: &mut Window,
                 cx: &mut Context<Workbench>| {
                    this.apply_waveform_csv_export(cx);
                },
            )),
    );
    if let Some(state) = png_path {
        row = row.child(
            div()
                .w(gpui_kit::px(metrics.signal_column))
                .h(gpui_kit::px(metrics.field_height))
                .child(
                    Input::new(state)
                        .id("waveform-png-export-path-input")
                        .aria_label("PNG export path"),
                ),
        );
    }
    row = row.child(
        Button::new("waveform-png-export-button")
            .label("Export PNG")
            .compact()
            .tooltip("Export the current results to the typed PNG path")
            .accessibility_label("Export PNG")
            .on_click(cx.listener(
                |this: &mut Workbench,
                 _: &ClickEvent,
                 _: &mut Window,
                 cx: &mut Context<Workbench>| {
                    this.apply_waveform_png_export(cx);
                },
            )),
    );
    let mut controls = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .child(section_header("Export CSV/PNG"))
        .child(row)
        .child(
            Label::new("typed paths \u{00b7} no native dialog")
                .id("waveform-csv-png-export-hint")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.faint)),
        );
    if let Some(confirmation) = csv_confirmation {
        controls = controls.child(
            Label::new(confirmation.to_string())
                .id("waveform-csv-export-confirmation")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.success)),
        );
    }
    if let Some(error) = csv_error {
        controls = controls.child(
            Label::new(format!("error: {error}"))
                .id("waveform-csv-export-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    if let Some(confirmation) = png_confirmation {
        controls = controls.child(
            Label::new(confirmation.to_string())
                .id("waveform-png-export-confirmation")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.success)),
        );
    }
    if let Some(error) = png_error {
        controls = controls.child(
            Label::new(format!("error: {error}"))
                .id("waveform-png-export-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    controls
}

/// Borrowed panels the Signals sidebar renders.
struct SignalsPanels<'a> {
    waveform: Option<&'a WaveformView>,
    vcd_path: Option<&'a Entity<InputState>>,
    vcd_error: Option<&'a str>,
    vcd_export_path: Option<&'a Entity<InputState>>,
    vcd_export_threshold: Option<&'a Entity<InputState>>,
    vcd_export_error: Option<&'a str>,
    vcd_export_confirmation: Option<&'a str>,
    project_open: bool,
}

/// Signals panel content: the VCD import and export controls, then the
/// waveform signal list or its empty state.
fn signals_panel(panels: SignalsPanels<'_>, cx: &mut Context<Workbench>) -> gpui_kit::Div {
    let SignalsPanels {
        waveform,
        vcd_path,
        vcd_error,
        vcd_export_path,
        vcd_export_threshold,
        vcd_export_error,
        vcd_export_confirmation,
        project_open,
    } = panels;
    let mut content = div().flex().flex_col().gap(gpui_kit::px(space.xs));
    content = content.child(vcd_import_controls(
        vcd_path,
        vcd_error,
        project_open,
        VcdImportSource::Signals,
        cx,
    ));
    content = content.child(vcd_export_controls(
        vcd_export_path,
        vcd_export_threshold,
        vcd_export_error,
        vcd_export_confirmation,
        waveform.is_some(),
        VcdExportSource::Signals,
        cx,
    ));
    match waveform {
        Some(view) => {
            content = content.child(waveform_signal_list(view, cx));
            content = content.child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(gpui_kit::px(space.xs))
                    .mt(gpui_kit::px(space.xs))
                    .child(
                        Button::new("waveform-show-all")
                            .label("Show all")
                            .compact()
                            .tooltip("Plot every signal")
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    if let Some(view) = this.waveform.as_mut() {
                                        view.show_all();
                                    }
                                    cx.notify();
                                },
                            )),
                    )
                    .child(
                        Button::new("waveform-hide-all")
                            .label("Hide all")
                            .compact()
                            .tooltip("Hide every trace")
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    if let Some(view) = this.waveform.as_mut() {
                                        view.hide_all();
                                    }
                                    cx.notify();
                                },
                            )),
                    )
                    .child(
                        Button::new("waveform-plot-only")
                            .label("Plot only")
                            .compact()
                            .tooltip("Plot only the selected signal")
                            .disabled(view.selected().is_none())
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    if let Some(view) = this.waveform.as_mut()
                                        && let Some(name) = view.selected().map(str::to_string)
                                    {
                                        view.show_only(&name);
                                    }
                                    cx.notify();
                                },
                            )),
                    ),
            );
        }
        None => {
            content = content.child(empty_state(
                "sidebar-signals-empty",
                "No results loaded",
                "Open a result set to list and toggle its signals here.",
            ));
        }
    }
    content
}

/// Markers panel content: filter chips, group headers, and the unified
/// ERC/DRC/LVS marker rows.
///
/// Element ids keep the historical `drc-marker-*` names because the headless
/// tests name these controls; the browser itself is source-agnostic.
fn markers_panel(
    db: &MarkerDb,
    filter: &MarkerFilter,
    selected: Option<MarkerId>,
    cx: &mut Context<Workbench>,
) -> gpui_kit::Div {
    let content = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .child(section_header("Markers"))
        .child(marker_filters(filter, cx))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    Label::new(format!(
                        "{} of {} markers",
                        db.query(filter).len(),
                        db.len()
                    ))
                    .id("marker-count")
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.muted)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(gpui_kit::px(space.hairline))
                        .child(marker_nav_button(
                            "marker-prev",
                            "\u{2039}",
                            "Previous marker",
                            cx,
                        ))
                        .child(marker_nav_button(
                            "marker-next",
                            "\u{203a}",
                            "Next marker",
                            cx,
                        )),
                ),
        );
    if db.is_empty() {
        return content.child(empty_state(
            "sidebar-markers-empty",
            "No markers loaded",
            "Open a DRC, ERC, or LVS report to review it here.",
        ));
    }
    content.child(marker_list(db, filter, selected, cx))
}

/// One command a marker filter chip applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkerFilterCommand {
    /// Show every severity (`None`) or only one.
    Severity(Option<Severity>),
    /// Toggle a source (`None` shows all).
    Source(MarkerSource),
    /// Include or hide waived markers.
    ToggleWaived,
}

impl MarkerFilterCommand {
    fn apply(self, filter: &mut MarkerFilter) {
        match self {
            MarkerFilterCommand::Severity(severity) => filter.severity = severity,
            MarkerFilterCommand::Source(source) => {
                filter.source = if filter.source == Some(source) {
                    None
                } else {
                    Some(source)
                };
            }
            MarkerFilterCommand::ToggleWaived => {
                filter.include_waived = !filter.include_waived;
            }
        }
    }
}

/// Severity and source filter chips.
fn marker_filters(filter: &MarkerFilter, cx: &mut Context<Workbench>) -> impl IntoElement {
    let mut severities = div()
        .flex()
        .flex_row()
        .gap(gpui_kit::px(space.hairline))
        .child(marker_filter_chip(
            "marker-filter-all".to_string(),
            "All".to_string(),
            filter.severity.is_none(),
            MarkerFilterCommand::Severity(None),
            cx,
        ));
    for severity in Severity::ALL {
        severities = severities.child(marker_filter_chip(
            format!("marker-filter-{}", severity.label().to_lowercase()),
            severity.label().to_string(),
            filter.severity == Some(severity),
            MarkerFilterCommand::Severity(Some(severity)),
            cx,
        ));
    }

    let mut sources = div().flex().flex_row().gap(gpui_kit::px(space.hairline));
    for source in MarkerSource::ALL {
        sources = sources.child(marker_filter_chip(
            format!("marker-source-{}", source.label().to_lowercase()),
            source.label().to_string(),
            filter.source == Some(source),
            MarkerFilterCommand::Source(source),
            cx,
        ));
    }
    sources = sources.child(marker_filter_chip(
        "marker-filter-waived".to_string(),
        "Waived".to_string(),
        filter.include_waived,
        MarkerFilterCommand::ToggleWaived,
        cx,
    ));

    div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline))
        .child(severities)
        .child(sources)
}

/// One toggleable filter chip.
fn marker_filter_chip(
    id: String,
    label: String,
    active: bool,
    command: MarkerFilterCommand,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .items_center()
        .h(gpui_kit::px(metrics.row_height_compact))
        .px(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.sm))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(if active {
            palette.accent
        } else {
            palette.border
        }))
        .bg(ink(if active {
            palette.accent_soft
        } else {
            palette.panel_raised
        }))
        .cursor_pointer()
        .text_size(gpui_kit::px(type_.caption))
        .text_color(ink(if active {
            palette.accent
        } else {
            palette.muted
        }))
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  _: &mut Window,
                  cx: &mut Context<Workbench>| {
                command.apply(&mut this.marker_filter);
                cx.notify();
            },
        ))
        .child(label)
}

/// Previous/next marker control.
fn marker_nav_button(
    id: &'static str,
    glyph: &'static str,
    label: &'static str,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(label)
        .tab_index(0)
        .flex()
        .items_center()
        .justify_center()
        .w(gpui_kit::px(metrics.row_height_compact))
        .h(gpui_kit::px(metrics.row_height_compact))
        .rounded(gpui_kit::px(radii.sm))
        .cursor_pointer()
        .text_size(gpui_kit::px(type_.caption))
        .text_color(ink(palette.muted))
        .hover(|style| style.bg(ink(palette.hover)))
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  _: &mut Window,
                  cx: &mut Context<Workbench>| {
                let delta = if id == "marker-next" { 1 } else { -1 };
                this.step_marker(delta);
                cx.notify();
            },
        ))
        .child(glyph)
}

/// Severity colour of a marker.
fn severity_color(severity: Severity) -> u32 {
    match severity {
        Severity::Info => palette.accent,
        Severity::Warning => palette.warning,
        Severity::Error => palette.error,
    }
}

/// Short severity glyph.
fn severity_glyph(severity: Severity) -> &'static str {
    match severity {
        Severity::Info => "i",
        Severity::Warning => "!",
        Severity::Error => "\u{00d7}",
    }
}

/// Geometry as durable text: a rectangle, a point, or a dash.
fn marker_geometry_text(geometry: Option<MarkerGeometry>) -> String {
    match geometry {
        Some(MarkerGeometry::Rect {
            min_x,
            min_y,
            max_x,
            max_y,
        }) => format!("[{min_x},{min_y}]..[{max_x},{max_y}]"),
        Some(MarkerGeometry::Point { x, y }) => format!("({x},{y})"),
        None => "\u{2014}".to_string(),
    }
}

/// One-line list text: index, rule, source, anchor, geometry.
fn marker_row_text(index: usize, marker: &Marker) -> String {
    format!(
        "#{index} {} \u{00b7} {} \u{00b7} {} \u{00b7} {}",
        marker.rule,
        marker.source.label(),
        marker.anchor.text(),
        marker_geometry_text(marker.geometry)
    )
}

/// Group headers with counts followed by the capped marker rows.
fn marker_list(
    db: &MarkerDb,
    filter: &MarkerFilter,
    selected: Option<MarkerId>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let counts: BTreeMap<String, usize> = db
        .groups()
        .into_iter()
        .map(|group| (group.label(), group.count))
        .collect();
    let queried = db.query(filter);
    let mut panel = div().flex().flex_col().gap(gpui_kit::px(space.hairline));
    let mut category = String::new();
    for (index, marker) in queried.iter().take(MAX_DRC_MARKERS).enumerate() {
        if marker.category() != category {
            category = marker.category();
            panel = panel.child(
                div()
                    .id(format!("marker-group-{index}"))
                    .mt(gpui_kit::px(space.xs))
                    .text_size(gpui_kit::px(type_.caption))
                    .font_weight(type_.weight_semibold.into())
                    .text_color(ink(palette.muted))
                    .child(format!(
                        "{} ({})",
                        category,
                        counts.get(&category).copied().unwrap_or(0)
                    )),
            );
        }
        panel = panel.child(marker_row(index, marker, db, selected, cx));
    }
    if queried.len() > MAX_DRC_MARKERS {
        panel = panel.child(
            Label::new(format!(
                "showing first {MAX_DRC_MARKERS} of {} markers",
                queried.len()
            ))
            .id("drc-marker-cap")
            .text_size(gpui_kit::px(type_.caption))
            .text_color(ink(palette.muted)),
        );
    }
    panel
}

/// One marker row: severity icon, summary text, and review tag hints.
fn marker_row(
    index: usize,
    marker: &Marker,
    db: &MarkerDb,
    selected: Option<MarkerId>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let is_selected = selected == Some(marker.id);
    let tags = db.tags(marker.id);
    let text = marker_row_text(index, marker);
    let id = marker.id;
    let mut row = div()
        .id(format!("drc-marker-row-{index}"))
        .test_support()
        .role(Role::ListItem)
        .aria_label(text.clone())
        .aria_selected(is_selected)
        .tab_index(0)
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  _: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.select_marker(id);
                cx.notify();
            },
        ))
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.xs))
        .h(gpui_kit::px(metrics.row_height))
        .px(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.md))
        .cursor_pointer()
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .w(gpui_kit::px(space.lg))
                .h(gpui_kit::px(space.lg))
                .rounded(gpui_kit::px(radii.sm))
                .bg(ink(severity_color(marker.severity)))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.on_accent))
                .child(severity_glyph(marker.severity)),
        )
        .child(
            Label::new(text)
                .id(format!("drc-marker-row-{index}-label"))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.text)),
        )
        .child(div().flex_grow(1.0));
    for (shown, text) in [(tags.important, "important"), (tags.waived, "waived")] {
        if shown {
            row = row.child(
                Label::new(text)
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.warning)),
            );
        }
    }
    if is_selected {
        row.bg(ink(palette.selection))
    } else {
        row.hover(|style| style.bg(ink(palette.hover)))
    }
}

/// Review panel content: counts, filters, grouped findings, detail, and
/// dispositions.
fn review_panel(
    artifact: Option<&ReviewArtifact>,
    state: &ReviewState,
    error: Option<&str>,
    path_input: Option<&Entity<InputState>>,
    cx: &mut Context<Workbench>,
) -> gpui_kit::Div {
    let mut content = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .p(gpui_kit::px(space.md))
        .child(section_header("Review"));

    if let Some(error) = error {
        content = content.child(
            Label::new(format!("review: {error}"))
                .id("review-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    let Some(artifact) = artifact else {
        return content.child(empty_state(
            "review-empty",
            "No review loaded",
            "Load a reviewer artifact to triage its findings.",
        ));
    };

    let counts = state.counts(artifact);
    content = content
        .child(
            Label::new(format!(
                "{} shown \u{00b7} {} new \u{00b7} {} ignored \u{00b7} {} parked",
                counts.visible, counts.new, counts.ignored, counts.parked
            ))
            .id("review-count")
            .text_size(gpui_kit::px(type_.caption))
            .text_color(ink(palette.muted)),
        )
        .child(review_filters(state, cx));

    if let Some(state_input) = path_input {
        content = content.child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(gpui_kit::px(space.xs))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_grow(1.0)
                        .gap(gpui_kit::px(space.hairline))
                        .child(
                            Label::new("Path filter")
                                .text_size(gpui_kit::px(type_.caption))
                                .text_color(ink(palette.muted)),
                        )
                        .child(
                            div().h(gpui_kit::px(metrics.field_height)).child(
                                Input::new(state_input)
                                    .id("review-path-filter")
                                    .aria_label("Review path filter"),
                            ),
                        ),
                )
                .child(
                    Button::new("review-path-apply")
                        .label("Apply")
                        .compact()
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                this.apply_review_path(cx);
                                cx.notify();
                            },
                        )),
                ),
        );
    }

    // Grouped findings.
    let visible = state.visible(artifact);
    let group_counts = artifact.group_counts();
    let mut list = div().flex().flex_col().gap(gpui_kit::px(space.hairline));
    let mut group = String::new();
    for (index, finding) in visible.iter().enumerate() {
        if finding.group != group {
            group = finding.group.clone();
            list = list.child(
                div()
                    .id(format!("review-group-{index}"))
                    .mt(gpui_kit::px(space.xs))
                    .text_size(gpui_kit::px(type_.caption))
                    .font_weight(type_.weight_semibold.into())
                    .text_color(ink(palette.muted))
                    .child(format!(
                        "{} ({})",
                        group,
                        group_counts.get(&group).copied().unwrap_or(0)
                    )),
            );
        }
        list = list.child(review_row(index, finding, state, cx));
    }
    if visible.is_empty() {
        list = list.child(
            Label::new("No findings match the filter")
                .id("review-list-empty")
                .p(gpui_kit::px(space.md))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
        );
    }
    content = content.child(list);

    // Detail and dispositions of the selected finding.
    if let Some(finding) = state
        .selected
        .and_then(|id| artifact.findings.iter().find(|finding| finding.id == id))
    {
        let ignored = state.ignored(finding.id);
        let parked = state.parked(finding.id);
        let draft = review::draft_issue(finding);
        let mut detail = div()
            .flex()
            .flex_col()
            .gap(gpui_kit::px(space.hairline))
            .child(info_row(
                "review-detail-severity",
                format!("severity: {}", finding.severity.label()),
            ))
            .child(info_row(
                "review-detail-group",
                format!("group: {}", finding.group),
            ))
            .child(info_row(
                "review-detail-path",
                format!("path: {}", finding.location()),
            ))
            .child(info_row(
                "review-detail-message",
                format!("message: {}", finding.message),
            ));
        if let Some(code) = finding.code_body.as_ref() {
            detail = detail.child(
                Label::new(code.clone())
                    .id("review-detail-code")
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.muted)),
            );
        }
        detail = detail
            .child(info_row(
                "review-issue-title",
                format!("issue: {}", draft.title),
            ))
            .child(
                // A bounded preview: the full body is what gets filed, not
                // what has to fit in a 288px dock.
                Label::new(preview_line(&draft.body, 120))
                    .id("review-issue-body")
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.faint)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(gpui_kit::px(space.hairline))
                    .child(
                        Button::new("review-ignore")
                            .label(if ignored { "Unignore" } else { "Ignore" })
                            .compact()
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    if let Some(id) = this.review_state.selected {
                                        if this.review_state.ignored(id) {
                                            this.review_state.unignore(id);
                                        } else {
                                            this.review_state.ignore(id);
                                        }
                                    }
                                    cx.notify();
                                },
                            )),
                    )
                    .child(
                        Button::new("review-park")
                            .label(if parked { "Unpark" } else { "Park" })
                            .compact()
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    if let Some(id) = this.review_state.selected {
                                        if this.review_state.parked(id) {
                                            this.review_state.unpark(id);
                                        } else {
                                            this.review_state.park(id);
                                        }
                                    }
                                    cx.notify();
                                },
                            )),
                    )
                    .child(
                        Button::new("review-baseline")
                            .label("Set baseline")
                            .compact()
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    if let Some(artifact) = this.review.clone() {
                                        this.review_state.set_baseline(&artifact);
                                    }
                                    cx.notify();
                                },
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(gpui_kit::px(space.hairline))
                    .child(
                        Button::new("review-bulk-ignore")
                            .label("Ignore group")
                            .compact()
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    this.bulk_review(Disposition::Ignore);
                                    cx.notify();
                                },
                            )),
                    )
                    .child(
                        Button::new("review-bulk-park")
                            .label("Park group")
                            .compact()
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    this.bulk_review(Disposition::Park);
                                    cx.notify();
                                },
                            )),
                    )
                    .child(
                        Button::new("review-file-issue")
                            .label("File issue")
                            .compact()
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    this.file_review_issue();
                                    cx.notify();
                                },
                            )),
                    ),
            );
        content = content.child(inspector_section("Selected finding", detail));
    }
    content
}

/// First non-empty line of a long text, bounded for dense panels.
fn preview_line(text: &str, limit: usize) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    if line.chars().count() <= limit {
        line.to_string()
    } else {
        format!("{}\u{2026}", line.chars().take(limit).collect::<String>())
    }
}

/// Review filter chips: diff mode, severity, and ignored inclusion.
fn review_filters(state: &ReviewState, cx: &mut Context<Workbench>) -> impl IntoElement {
    let filter = &state.filter;
    let mut severities = div()
        .flex()
        .flex_row()
        .gap(gpui_kit::px(space.hairline))
        .child(review_chip(
            "review-filter-all".to_string(),
            "All".to_string(),
            filter.severity.is_none(),
            ReviewCommand::Severity(None),
            cx,
        ));
    for severity in ReviewSeverity::ALL {
        severities = severities.child(review_chip(
            format!("review-filter-{}", severity.as_str()),
            severity.label().to_string(),
            filter.severity == Some(severity),
            ReviewCommand::Severity(Some(severity)),
            cx,
        ));
    }
    let mut modes = div()
        .flex()
        .flex_row()
        .gap(gpui_kit::px(space.hairline))
        .child(review_chip(
            "review-filter-diff".to_string(),
            "New only".to_string(),
            filter.new_only,
            ReviewCommand::ToggleDiff,
            cx,
        ))
        .child(review_chip(
            "review-filter-ignored".to_string(),
            "Show ignored".to_string(),
            filter.include_ignored,
            ReviewCommand::ToggleIgnored,
            cx,
        ));
    modes = modes.child(review_chip(
        "review-next".to_string(),
        "\u{203a}".to_string(),
        false,
        ReviewCommand::Next,
        cx,
    ));
    modes = modes.child(review_chip(
        "review-prev".to_string(),
        "\u{2039}".to_string(),
        false,
        ReviewCommand::Previous,
        cx,
    ));
    div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline))
        .child(severities)
        .child(modes)
}

/// One command a review chip applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReviewCommand {
    /// Only this severity (`None` shows all).
    Severity(Option<ReviewSeverity>),
    /// Toggle new-since-baseline.
    ToggleDiff,
    /// Toggle ignored findings.
    ToggleIgnored,
    /// Select the next finding.
    Next,
    /// Select the previous finding.
    Previous,
}

/// One clickable review chip.
fn review_chip(
    id: String,
    label: String,
    active: bool,
    command: ReviewCommand,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Button)
        .aria_label(label.clone())
        .aria_selected(active)
        .tab_index(0)
        .flex()
        .items_center()
        .h(gpui_kit::px(metrics.row_height_compact))
        .px(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.sm))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(if active {
            palette.accent
        } else {
            palette.border
        }))
        .bg(ink(if active {
            palette.accent_soft
        } else {
            palette.panel_raised
        }))
        .cursor_pointer()
        .text_size(gpui_kit::px(type_.caption))
        .text_color(ink(if active {
            palette.accent
        } else {
            palette.muted
        }))
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  _: &mut Window,
                  cx: &mut Context<Workbench>| {
                match command {
                    ReviewCommand::Severity(severity) => {
                        this.review_state.filter.severity = severity
                    }
                    ReviewCommand::ToggleDiff => {
                        this.review_state.filter.new_only = !this.review_state.filter.new_only
                    }
                    ReviewCommand::ToggleIgnored => {
                        this.review_state.filter.include_ignored =
                            !this.review_state.filter.include_ignored
                    }
                    ReviewCommand::Next | ReviewCommand::Previous => {
                        if let Some(artifact) = this.review.clone() {
                            let delta = if command == ReviewCommand::Next {
                                1
                            } else {
                                -1
                            };
                            this.review_state.step(&artifact, delta);
                            if let Some(id) = this.review_state.selected {
                                this.select_review_finding(id);
                            }
                        }
                    }
                }
                cx.notify();
            },
        ))
        .child(label)
}

/// Severity colour of a review finding.
fn review_severity_color(severity: ReviewSeverity) -> u32 {
    match severity {
        ReviewSeverity::Info => palette.accent,
        ReviewSeverity::Warning => palette.warning,
        ReviewSeverity::Error => palette.error,
        ReviewSeverity::Critical => palette.critical,
    }
}

/// One finding row: severity chip, message, and disposition tags.
fn review_row(
    index: usize,
    finding: &review::Finding,
    state: &ReviewState,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let id = finding.id;
    let selected = state.selected == Some(id);
    let ignored = state.ignored(id);
    let parked = state.parked(id);
    let mut row = div()
        .id(format!("review-finding-{index}"))
        .test_support()
        .role(Role::ListItem)
        .aria_label(finding.message.clone())
        .aria_selected(selected)
        .tab_index(0)
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  _: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.select_review_finding(id);
                cx.notify();
            },
        ))
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.xs))
        .h(gpui_kit::px(metrics.row_height))
        .px(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.md))
        .cursor_pointer()
        .child(
            div()
                .w(gpui_kit::px(space.xs))
                .h(gpui_kit::px(space.xs))
                .rounded(gpui_kit::px(radii.full))
                .bg(ink(review_severity_color(finding.severity))),
        )
        .child(
            Label::new(finding.message.clone())
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.text)),
        )
        .child(div().flex_grow(1.0));
    for (shown, text) in [(parked, "parked"), (ignored, "ignored")] {
        if shown {
            row = row.child(
                Label::new(text)
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.warning)),
            );
        }
    }
    if selected {
        row.bg(ink(palette.selection))
    } else {
        row.hover(|style| style.bg(ink(palette.hover)))
    }
}

/// Stable element id of a panel's tab button.
///
/// The browser tab ids predate docking and are kept because the headless
/// tests and the accessibility tree name those tabs.
fn panel_tab_id(panel: PanelKind) -> &'static str {
    match panel {
        PanelKind::Hierarchy => "sidebar-tab-hierarchy",
        PanelKind::Signals => "sidebar-tab-signals",
        PanelKind::Markers => "sidebar-tab-markers",
        PanelKind::Review => "review-tab",
        PanelKind::Inspector => "inspector-tab",
    }
}

/// One dock area: tab strip, dock controls, and the active panel.
///
/// gpui-kit's TabBar is styled by the gpui-component theme palette while
/// ICStudio owns its tokens (ADR-0002), so the strip is primitives with
/// Role::Tab and aria-selected, keeping keyboard semantics (tab_index).
fn dock_area(workbench: &Workbench, dock: Dock, cx: &mut Context<Workbench>) -> impl IntoElement {
    let area = workbench.workspace.dock(dock);
    let dock_id = format!("dock-{}", dock.as_str());
    if area.tabs.is_empty() {
        return div()
            .id(dock_id)
            .test_support()
            .w(gpui_kit::px(space.zero))
            .h(gpui_kit::px(space.zero));
    }

    let mut tabs = div()
        .id(if dock == Dock::Left {
            "sidebar-tabs".to_string()
        } else {
            format!("{dock_id}-tabs")
        })
        .test_support()
        .role(Role::TabList)
        .aria_label(format!("{} dock tabs", dock.label()))
        .flex()
        .flex_row()
        .items_end()
        .gap(gpui_kit::px(space.hairline))
        .px(gpui_kit::px(space.md))
        .pt(gpui_kit::px(space.sm))
        .h(gpui_kit::px(metrics.tab_height + space.sm))
        .bg(ink(palette.panel))
        .border_b(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border));

    for (index, panel) in area.tabs.iter().enumerate() {
        let panel = *panel;
        let selected = index == area.active;
        let item = div()
            .id(panel_tab_id(panel))
            .test_support()
            .role(Role::Tab)
            .aria_label(panel.label())
            .aria_selected(selected)
            .tab_index(0)
            .flex()
            .items_center()
            .h(gpui_kit::px(metrics.tab_height))
            .px(gpui_kit::px(space.md))
            .rounded_t(gpui_kit::px(radii.md))
            .border(gpui_kit::px(space.hairline))
            .cursor_pointer()
            .text_size(gpui_kit::px(type_.label))
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<Workbench>| {
                    this.workspace.activate(panel);
                    cx.notify();
                },
            ))
            .child(panel.label());
        tabs = tabs.child(if selected {
            item.bg(ink(palette.panel_raised))
                .border_color(ink(palette.border))
                .text_color(ink(palette.accent))
                .font_weight(type_.weight_semibold.into())
        } else {
            item.border_color(ink(palette.panel))
                .text_color(ink(palette.muted))
                .hover(|style| style.bg(ink(palette.hover)))
        });
    }

    // Dock controls: collapse, reorder the active tab, and dock/undock it.
    let active = area.active_panel();
    let collapsed = area.collapsed;
    let home =
        active.is_some_and(|panel| workbench.workspace.panel_dock(panel) == Some(panel.home()));
    let control = |id: String, label: &'static str, aria: String| {
        // 24 px pointer target (WCAG 2.2 SC 2.5.8) with a tooltip carrying the
        // same name as the accessible label.
        Button::new(id)
            .label(label)
            .compact()
            .tooltip(aria.clone())
            .accessibility_label(aria)
            .w(gpui_kit::px(space.xxl))
            .h(gpui_kit::px(space.xxl))
    };
    tabs = tabs
        .child(div().flex_grow(1.0))
        .child(
            control(
                format!("dock-collapse-{}", dock.as_str()),
                if collapsed { "\u{25b8}" } else { "\u{25be}" },
                format!("{} content", if collapsed { "Show" } else { "Hide" }),
            )
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<Workbench>| {
                    let area = this.workspace.dock_mut(dock);
                    area.collapsed = !area.collapsed;
                    cx.notify();
                },
            )),
        )
        .child(
            control(
                format!("dock-tab-prev-{}", dock.as_str()),
                "\u{2039}",
                "Move tab left".to_string(),
            )
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<Workbench>| {
                    this.workspace.dock_mut(dock).move_active(-1);
                    cx.notify();
                },
            )),
        )
        .child(
            control(
                format!("dock-tab-next-{}", dock.as_str()),
                "\u{203a}",
                "Move tab right".to_string(),
            )
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<Workbench>| {
                    this.workspace.dock_mut(dock).move_active(1);
                    cx.notify();
                },
            )),
        )
        .child(
            control(
                format!("dock-undock-{}", dock.as_str()),
                if home { "\u{2913}" } else { "\u{2911}" },
                format!(
                    "{} {}",
                    if home { "Undock" } else { "Dock" },
                    active.map(PanelKind::label).unwrap_or("panel")
                ),
            )
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<Workbench>| {
                    if let Some(panel) = active {
                        this.workspace.toggle_docked(panel);
                    }
                    cx.notify();
                },
            )),
        );

    let mut panel = div()
        .id(dock_id)
        .test_support()
        .role(Role::Navigation)
        .aria_label(format!("{} dock", dock.label()))
        .flex()
        .flex_col()
        .bg(ink(palette.panel));
    panel = match dock {
        Dock::Left => panel
            .w(gpui_kit::px(metrics.sidebar_width))
            .h_full()
            .border_r(gpui_kit::px(space.hairline))
            .border_color(ink(palette.border)),
        Dock::Right => panel
            .w(gpui_kit::px(metrics.inspector_width))
            .h_full()
            .border_l(gpui_kit::px(space.hairline))
            .border_color(ink(palette.border)),
        Dock::Bottom => panel
            .w_full()
            .h(gpui_kit::px(if collapsed {
                metrics.tab_height + space.sm
            } else {
                metrics.bottom_dock_height
            }))
            .border_t(gpui_kit::px(space.hairline))
            .border_color(ink(palette.border)),
    };
    panel = panel.child(tabs);
    if !collapsed {
        panel = panel.child(dock_content(workbench, dock, cx));
    }
    if dock == Dock::Left {
        panel = panel.child(highlight_legend(&workbench.highlights, cx));
        panel = panel.child(workspace_controls(workbench, cx));
    }
    panel
}

/// Content of a dock's active tab. Inactive tabs are rebuilt when activated.
fn dock_content(
    workbench: &Workbench,
    dock: Dock,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let active = workbench.workspace.dock(dock).active_panel();
    let mut content = div()
        .id(format!("dock-{}-content", dock.as_str()))
        .flex()
        .flex_col()
        .flex_grow(1.0)
        .overflow_y_scroll();
    match active {
        Some(PanelKind::Hierarchy) => {
            let current_design = workbench.current_design();
            content = content.child(div().p(gpui_kit::px(space.md)).child(hierarchy_panel(
                HierarchyPanels {
                    snapshot: workbench.snapshot.as_ref(),
                    selection: workbench.selection.as_ref(),
                    layout: workbench.layout.as_ref(),
                    stored: &workbench.stored,
                    view_links: &workbench.view_links,
                    view_link_error: workbench.view_link_error.as_deref(),
                    current_design: current_design.as_ref(),
                    project_path: workbench.project_path.as_ref(),
                    display_resources: workbench.display_resources.as_ref(),
                    display_error: workbench.display_error.as_deref(),
                },
                cx,
            )));
        }
        Some(PanelKind::Signals) => {
            content = content.child(div().p(gpui_kit::px(space.md)).child(signals_panel(
                SignalsPanels {
                    waveform: workbench.waveform.as_ref(),
                    vcd_path: workbench.vcd_path_input.as_ref(),
                    vcd_error: workbench.waveform_error.as_deref(),
                    vcd_export_path: workbench.vcd_export_path_input.as_ref(),
                    vcd_export_threshold: workbench.vcd_export_threshold_input.as_ref(),
                    vcd_export_error: workbench.waveform_export_error.as_deref(),
                    vcd_export_confirmation: workbench.waveform_export_confirmation.as_deref(),

                    project_open: workbench.project_root.is_some(),
                },
                cx,
            )));
        }
        Some(PanelKind::Markers) => {
            content = content.child(div().p(gpui_kit::px(space.md)).child(markers_panel(
                &workbench.markers,
                &workbench.marker_filter,
                workbench.marker_selected,
                cx,
            )));
        }
        Some(PanelKind::Review) => {
            content = content.child(review_panel(
                workbench.review.as_ref(),
                &workbench.review_state,
                workbench.review_error.as_deref(),
                workbench.review_path.as_ref(),
                cx,
            ));
        }
        Some(PanelKind::Inspector) => {
            let multi_target = workbench.multi_target();
            let multi_fields = multi_target
                .as_ref()
                .map(|target| workbench.multi_fields(target))
                .unwrap_or_default();
            content = content.child(inspector(
                InspectorPanels {
                    snapshot: workbench.snapshot.as_ref(),
                    selection: workbench.selection.as_ref(),
                    schematic: workbench.schematic.as_ref(),
                    layout: workbench.layout.as_ref(),
                    symbol: workbench.symbol.as_ref(),
                    waveform: workbench.waveform.as_ref(),
                    waveform_x_input: workbench.waveform_x_input.as_ref(),
                    waveform_level_input: workbench.waveform_level_input.as_ref(),
                    waveform_error: workbench.waveform_error.as_deref(),
                    markers: &workbench.markers,
                    marker_selected: workbench.marker_selected,
                    marker_waiver_reason: workbench.marker_waiver_reason.as_ref(),
                    multi_target,
                    multi_fields,
                    multi_inputs: &workbench.multi_inputs,
                    multi_error: workbench.multi_error.as_deref(),
                    cross_probe: workbench.cross_probe.as_ref(),
                    last_error: workbench.last_error.as_deref(),
                    pending_pin: workbench.pending_pin.as_ref(),
                    pending_merge: workbench.pending_merge.as_ref(),
                    highlights: &workbench.highlights,
                    selected_label: workbench
                        .schematic
                        .as_ref()
                        .and_then(|canvas| {
                            canvas
                                .selected_label
                                .and_then(|index| canvas.scene.labels().get(index))
                        })
                        .map(|label| label.net().to_string()),
                    pin_selection: workbench
                        .schematic
                        .as_ref()
                        .and_then(|canvas| canvas.pin_selection_text()),
                },
                cx,
            ));
        }
        None => {}
    }
    content
}

/// Net-highlight legend: eight group swatches, the active group, and clear
/// actions. A swatch click activates its group and assigns the probed net.
fn highlight_legend(groups: &HighlightGroups, cx: &mut Context<Workbench>) -> impl IntoElement {
    let mut swatches = div()
        .id("highlight-swatches")
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.xs));
    for group in 0..HighlightGroups::COUNT {
        let net = groups.net(group);
        let active = groups.active == group;
        let color = groups.color(group);
        swatches = swatches.child(
            div()
                .id(format!("highlight-group-{group}"))
                .test_support()
                .role(Role::Button)
                .aria_label(format!("group {group}: {}", net.unwrap_or("empty")))
                .aria_selected(active)
                .tab_index(0)
                .flex()
                .items_center()
                .justify_center()
                .w(gpui_kit::px(space.xl))
                .h(gpui_kit::px(space.xl))
                .rounded(gpui_kit::px(radii.sm))
                .border(gpui_kit::px(if active {
                    space.hairline * metrics.stroke_strong
                } else {
                    space.hairline
                }))
                .border_color(ink(if net.is_some() {
                    color
                } else if active {
                    palette.accent
                } else {
                    palette.border
                }))
                .bg(if net.is_some() {
                    ink(color)
                } else {
                    ink(palette.panel_raised)
                })
                .cursor_pointer()
                .text_size(gpui_kit::px(type_.caption))
                .text_color(if net.is_some() {
                    ink(palette.on_accent)
                } else {
                    ink(palette.muted)
                })
                .on_click(cx.listener(
                    move |this: &mut Workbench,
                          _: &ClickEvent,
                          window: &mut Window,
                          cx: &mut Context<Workbench>| {
                        this.assign_probe_group(group);
                        this.focus_shell(window, cx);
                        cx.notify();
                    },
                ))
                .child(format!("{group}")),
        );
    }

    let active = groups.active;
    let active_net = groups.active_net().unwrap_or("empty").to_string();
    div()
        .id("highlight-legend")
        .test_support()
        .role(Role::Group)
        .aria_label("Net highlight groups")
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .p(gpui_kit::px(space.md))
        .border_t(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .bg(ink(palette.panel))
        .child(section_header("Net highlights"))
        .child(swatches)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(gpui_kit::px(space.xs))
                .child(
                    Label::new(format!("active: {active} \u{00b7} {active_net}"))
                        .id("highlight-active")
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(palette.muted)),
                )
                .child(
                    Button::new("highlight-clear-active")
                        .label("Clear")
                        .compact()
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                this.highlights.clear(this.highlights.active);
                                cx.notify();
                            },
                        )),
                )
                .child(
                    Button::new("highlight-clear-all")
                        .label("Clear all")
                        .compact()
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                this.highlights.clear_all();
                                this.probed_net = None;
                                cx.notify();
                            },
                        )),
                ),
        )
}

/// Uppercase-ish section label used by the sidebar and inspector.
fn section_header(title: &'static str) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .h(gpui_kit::px(metrics.section_header_height))
        .text_size(gpui_kit::px(type_.caption))
        .font_weight(type_.weight_semibold.into())
        .text_color(ink(palette.muted))
        .child(title)
}

/// Named-workspace controls in the left dock footer: activity label, name
/// field, save/load/delete, saved workspaces, and the last error.
fn workspace_controls(workbench: &Workbench, cx: &mut Context<Workbench>) -> impl IntoElement {
    let mut controls = div()
        .id("workspace-controls")
        .test_support()
        .role(Role::Group)
        .aria_label("Workspaces")
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .p(gpui_kit::px(space.md))
        .border_t(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    Label::new(format!(
                        "activity: {}",
                        workbench.workspace.activity.label()
                    ))
                    .id("workspace-activity")
                    .text_size(gpui_kit::px(type_.caption))
                    .font_weight(type_.weight_semibold.into())
                    .text_color(ink(palette.accent)),
                )
                .child(
                    Label::new(format!("{} saved", workbench.saved_workspaces.len()))
                        .id("workspace-saved-count")
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(palette.muted)),
                ),
        );

    if let Some(state) = workbench.workspace_name.as_ref() {
        controls = controls.child(
            div().h(gpui_kit::px(metrics.field_height)).child(
                Input::new(state)
                    .id("workspace-name")
                    .aria_label("Workspace name"),
            ),
        );
    }

    controls = controls.child(
        div()
            .flex()
            .flex_row()
            .gap(gpui_kit::px(space.xs))
            .child(
                Button::new("workspace-save")
                    .label("Save")
                    .compact()
                    .on_click(cx.listener(
                        |this: &mut Workbench,
                         _: &ClickEvent,
                         _: &mut Window,
                         cx: &mut Context<Workbench>| {
                            let name = this.workspace_name_value(cx);
                            this.save_workspace(&name, cx);
                        },
                    )),
            )
            .child(
                Button::new("workspace-load")
                    .label("Load")
                    .compact()
                    .on_click(cx.listener(
                        |this: &mut Workbench,
                         _: &ClickEvent,
                         _: &mut Window,
                         cx: &mut Context<Workbench>| {
                            let name = this.workspace_name_value(cx);
                            this.load_workspace(&name, cx);
                        },
                    )),
            )
            .child(
                Button::new("workspace-delete")
                    .label("Delete")
                    .compact()
                    .on_click(cx.listener(
                        |this: &mut Workbench,
                         _: &ClickEvent,
                         _: &mut Window,
                         cx: &mut Context<Workbench>| {
                            let name = this.workspace_name_value(cx);
                            this.delete_workspace(&name, cx);
                        },
                    )),
            ),
    );

    if !workbench.saved_workspaces.is_empty() {
        let mut list = div().flex().flex_col().gap(gpui_kit::px(space.hairline));
        for name in workbench.saved_workspaces.keys() {
            let workspace = name.clone();
            list = list.child(
                div()
                    .id(format!("workspace-chip-{name}"))
                    .test_support()
                    .role(Role::Button)
                    .aria_label(format!("Load workspace {name}"))
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .h(gpui_kit::px(metrics.row_height_compact))
                    .px(gpui_kit::px(space.xs))
                    .rounded(gpui_kit::px(radii.sm))
                    .cursor_pointer()
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.text))
                    .hover(|style| style.bg(ink(palette.hover)))
                    .on_click(cx.listener(
                        move |this: &mut Workbench,
                              _: &ClickEvent,
                              _: &mut Window,
                              cx: &mut Context<Workbench>| {
                            this.load_workspace(&workspace, cx);
                        },
                    ))
                    .child(name.clone()),
            );
        }
        controls = controls.child(list);
    }

    if let Some(error) = workbench.workspace_error.as_deref() {
        controls = controls.child(
            Label::new(format!("workspace: {error}"))
                .id("workspace-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    controls
}

/// Cell tree of the open layout: one row per cell occurrence with the direct
/// shape count per layer, then the visible layer legend.
fn layout_tree(
    canvas: &LayoutCanvas,
    display_resources: Option<&DisplayResources>,
    display_error: Option<&str>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let mut panel = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline))
        .mt(gpui_kit::px(space.md))
        .child(section_header("Layout"));

    for row in canvas.scene.instances() {
        let row_id = format!("layout-tree-{}", row.path_text());
        let counts = if row.layer_counts().is_empty() {
            "no shapes".to_string()
        } else {
            row.layer_counts()
                .iter()
                .map(|((layer, datatype), count)| format!("{layer}/{datatype}: {count}"))
                .collect::<Vec<_>>()
                .join(" \u{00b7} ")
        };
        let text = match row.instance() {
            Some(instance) => format!("{instance} \u{2192} {} \u{00b7} {counts}", row.cell()),
            None => format!("{} \u{00b7} {counts}", row.cell()),
        };
        // Rows below the top cell select their instance occurrence on the
        // layout canvas, so the tree and the canvas agree.
        let instance_path: Vec<String> = row.path().iter().skip(1).cloned().collect();
        let clickable = !instance_path.is_empty();
        let row_element = div()
            .id(row_id.clone())
            .test_support()
            .role(Role::TreeItem)
            .aria_label(text.clone())
            .aria_level(row.depth() + 1)
            .tab_index(0)
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      window: &mut Window,
                      cx: &mut Context<Workbench>| {
                    if !clickable {
                        return;
                    }
                    this.focus_shell(window, cx);
                    this.active_canvas = ActiveCanvas::Layout;
                    if let Some(canvas) = this.layout.as_mut() {
                        canvas.selected = Some(LayoutSelection::Instance(instance_path.clone()));
                        canvas.last_click = None;
                    }
                    let labels = instance_path.iter().cloned().collect();
                    this.set_cross_probe(ProbeSource::Layout, labels);
                    cx.notify();
                },
            ))
            .cursor_pointer()
            .hover(|style| style.bg(ink(palette.hover)))
            .flex_row()
            .items_center()
            .gap(gpui_kit::px(space.xs))
            .h(gpui_kit::px(metrics.row_height_compact))
            .pl(gpui_kit::px(space.xs + row.depth() as f32 * space.lg))
            .pr(gpui_kit::px(space.xs))
            .rounded(gpui_kit::px(radii.sm))
            .child(
                // Hierarchy depth marker: a small square per occurrence.
                div()
                    .w(gpui_kit::px(space.xs))
                    .h(gpui_kit::px(space.xs))
                    .rounded(gpui_kit::px(radii.sm))
                    .bg(ink(palette.border_strong)),
            )
            .child(
                Label::new(text)
                    .id(format!("{row_id}-label"))
                    .text_size(gpui_kit::px(type_.label))
                    .text_color(ink(palette.muted)),
            );
        panel = panel.child(row_element);
    }

    let layers = canvas
        .scene
        .visible_layers()
        .iter()
        .map(|(layer, datatype)| format!("{layer}/{datatype}"))
        .collect::<Vec<_>>()
        .join(", ");
    panel = panel.child(
        Label::new(format!("layers: {layers}"))
            .id("layout-layers")
            .mt(gpui_kit::px(space.xs))
            .text_size(gpui_kit::px(type_.caption))
            .text_color(ink(palette.muted)),
    );

    // Layer palette (LSW): one row per layer present in the scene, with a
    // visibility toggle and a pick that the add-rectangle form uses.
    panel = panel.child(section_header("Layers"));
    if let Some(error) = display_error {
        panel = panel.child(
            Label::new(format!("error: {error}"))
                .id("layout-display-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    let mut layer_rows = div()
        .id("layout-layer-palette")
        .test_support()
        .role(Role::List)
        .aria_label("Layout layers")
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline));
    for (layer, datatype) in canvas.scene.visible_layers() {
        let key = (*layer, *datatype);
        let visible = !canvas.hidden_layers.contains(&key);
        let active = canvas.active_layer == Some(key);
        let count = canvas
            .scene
            .shapes()
            .iter()
            .filter(|shape| (shape.layer(), shape.datatype()) == key)
            .count();
        let color = layer_color_with_display(display_resources, *layer, *datatype);
        let row_id = format!("layout-layer-{layer}-{datatype}");
        layer_rows = layer_rows.child(
            div()
                .id(row_id.clone())
                .test_support()
                .role(Role::Button)
                .aria_label(format!("layer {layer}/{datatype}, {count} shape(s)"))
                .aria_selected(active)
                .tab_index(0)
                .flex()
                .flex_row()
                .items_center()
                .gap(gpui_kit::px(space.sm))
                .h(gpui_kit::px(metrics.row_height))
                .px(gpui_kit::px(space.xs))
                .rounded(gpui_kit::px(radii.sm))
                .cursor_pointer()
                .hover(|style| style.bg(ink(palette.hover)))
                .on_click(cx.listener(
                    move |this: &mut Workbench,
                          _: &ClickEvent,
                          _: &mut Window,
                          cx: &mut Context<Workbench>| {
                        if let Some(canvas) = this.layout.as_mut() {
                            canvas.active_layer = Some(key);
                        }
                        cx.notify();
                    },
                ))
                .child(
                    div()
                        .id(format!("layout-layer-toggle-{layer}-{datatype}"))
                        .test_support()
                        .role(Role::CheckBox)
                        .aria_label(format!("show layer {layer}/{datatype}"))
                        .aria_toggled(if visible {
                            Toggled::True
                        } else {
                            Toggled::False
                        })
                        .w(gpui_kit::px(space.lg))
                        .h(gpui_kit::px(space.lg))
                        .rounded(gpui_kit::px(radii.sm))
                        .border(gpui_kit::px(space.hairline))
                        .border_color(ink(if visible {
                            palette.accent
                        } else {
                            palette.border_strong
                        }))
                        .bg(ink(if visible {
                            palette.accent
                        } else {
                            palette.panel_raised
                        }))
                        .cursor_pointer()
                        .on_click(cx.listener(
                            move |this: &mut Workbench,
                                  _: &ClickEvent,
                                  _: &mut Window,
                                  cx: &mut Context<Workbench>| {
                                if let Some(canvas) = this.layout.as_mut()
                                    && !canvas.hidden_layers.remove(&key)
                                {
                                    canvas.hidden_layers.insert(key);
                                }
                                cx.notify();
                            },
                        )),
                )
                .child(
                    div()
                        .w(gpui_kit::px(space.md))
                        .h(gpui_kit::px(space.md))
                        .rounded(gpui_kit::px(radii.sm))
                        .bg(ink(color)),
                )
                .child(
                    // Display-file name for a matching pair, else the
                    // synthesized name, so a row always shows a name.
                    Label::new(layer_display_name(display_resources, *layer, *datatype))
                        .id(format!("{row_id}-label"))
                        .text_size(gpui_kit::px(type_.label))
                        .text_color(ink(if active { palette.accent } else { palette.text })),
                )
                .child(
                    Label::new(format!("{count}"))
                        .id(format!("{row_id}-count"))
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(palette.faint)),
                ),
        );
    }
    panel = panel.child(layer_rows);
    panel = panel.child(
        Label::new(match canvas.active_layer {
            Some((layer, datatype)) => format!("active layer: {layer}/{datatype}"),
            None => "active layer: none".to_string(),
        })
        .id("layout-active-layer")
        .text_size(gpui_kit::px(type_.caption))
        .text_color(ink(palette.muted)),
    );

    // PCell palette: one button per registry built-in. Selecting a cell
    // arms placement (Place mode); the parameter fields below it feed the
    // PCell ABI as strings (`w`/`l` like `2u`, plus `fingers` for MOSFETs
    // and `segments` for the resistor, where applicable).
    panel = panel.child(section_header("PCells"));
    let mut pcell_palette = div()
        .id("pcell-palette")
        .test_support()
        .role(Role::Toolbar)
        .aria_label("PCell palette")
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline));
    let registry_names: Vec<String> = builtin_pcell_registry()
        .map(|registry| {
            registry
                .names()
                .into_iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let pcell_editable = canvas.session.is_some();
    for name in &registry_names {
        let Some(choice) = PcellChoice::from_name(name) else {
            continue;
        };
        let armed = canvas.pcell == Some(choice);
        let parameters = choice.parameters().join(", ");
        pcell_palette = pcell_palette.child(
            Button::new(choice.id())
                .label(format!(
                    "{} \u{00b7} {parameters}{}",
                    choice.name(),
                    if armed { " \u{00b7} armed" } else { "" }
                ))
                .compact()
                .tooltip(format!("Place a {name} PCell"))
                .disabled(!pcell_editable)
                .on_click(cx.listener(
                    move |this: &mut Workbench,
                          _: &ClickEvent,
                          window: &mut Window,
                          cx: &mut Context<Workbench>| {
                        this.arm_pcell(choice);
                        this.focus_shell(window, cx);
                        cx.notify();
                    },
                )),
        );
    }
    pcell_palette = pcell_palette.child(
        Label::new(match canvas.pcell {
            Some(choice) => format!(
                "PCell armed: {} \u{00b7} click the layout canvas",
                choice.name()
            ),
            None => "PCell: none selected".to_string(),
        })
        .id("pcell-armed")
        .text_size(gpui_kit::px(type_.label))
        .text_color(ink(palette.muted)),
    );
    panel = panel.child(pcell_palette);
    if let Some(form) = canvas
        .session
        .as_ref()
        .and_then(|session| session.form.as_ref())
    {
        panel = panel
            .child(field_row([
                text_field("pcell-w", "w", &form.pcell_w),
                text_field("pcell-l", "l", &form.pcell_l),
            ]))
            .child(field_row([
                text_field("pcell-fingers", "fingers", &form.pcell_fingers),
                text_field("pcell-segments", "segments", &form.pcell_segments),
            ]))
            .child(
                Label::new(
                    "empty PCell fields use defaults \u{00b7} a cell-name collision is rejected, never renamed",
                )
                .id("pcell-defaults")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.faint)),
            );
    }
    if canvas.scene.truncated() {
        panel = panel.child(
            Label::new(format!("depth limit: {MAX_DEPTH}"))
                .id("layout-depth-limit")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.warning)),
        );
    }
    panel
}

fn hierarchy_row(
    cx: &mut Context<Workbench>,
    selection: Selection,
    path: String,
    depth: usize,
    is_selected: bool,
) -> impl IntoElement {
    let display = path.replace('/', " / ");
    let row_id = format!("hierarchy-{}-{path}", selection.kind.label());
    let click_selection = selection.clone();
    let on_click = cx.listener(
        move |this: &mut Workbench, _: &ClickEvent, _: &mut Window, cx: &mut Context<Workbench>| {
            this.selection = Some(click_selection.clone());
            cx.notify();
        },
    );

    let kind_color = match selection.kind {
        SelectionKind::Library => palette.accent,
        SelectionKind::Cell => palette.success,
        SelectionKind::View => palette.muted,
    };
    let mut row = div()
        .id(row_id.clone())
        .test_support()
        .role(Role::TreeItem)
        .aria_label(display.clone())
        .aria_selected(is_selected)
        .aria_level(depth + 1)
        .tab_index(0)
        .on_click(on_click)
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.sm))
        .h(gpui_kit::px(metrics.row_height))
        .pl(gpui_kit::px(space.xs + depth as f32 * space.lg))
        .pr(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.md))
        .cursor_pointer()
        .text_size(gpui_kit::px(type_.label))
        .child(
            div()
                .w(gpui_kit::px(space.xs))
                .h(gpui_kit::px(space.xs))
                .rounded(gpui_kit::px(radii.sm))
                .bg(ink(kind_color)),
        )
        .child(Label::new(display).id(format!("{row_id}-label")));

    if is_selected {
        row = row.bg(ink(palette.selection)).text_color(ink(palette.text));
    } else {
        row = row
            .text_color(ink(palette.text))
            .hover(|style| style.bg(ink(palette.hover)));
    }
    row
}

/// Borrowed canvases the centre region renders.
struct CanvasPanels<'a> {
    schematic: Option<&'a SchematicCanvas>,
    layout: Option<&'a LayoutCanvas>,
    symbol: Option<&'a SymbolCanvas>,
    waveform: Option<&'a WaveformView>,
    markers: &'a MarkerDb,
    marker_selected: Option<MarkerId>,
    marker_layout: Option<&'a str>,
    probe: Option<&'a CrossProbe>,
    viewport: CanvasViewport,
    marquee: Option<Marquee>,
    pending_pin: Option<&'a (String, usize)>,
    mode: CanvasMode,
    measure: Option<(MeasurePoint, MeasurePoint)>,
    highlights: &'a HighlightGroups,
    /// Probed net whose XL flight lines paint on the layout canvas, if it
    /// is still held by a highlight group.
    flight_net: Option<&'a str>,
    /// Stored symbols offered by the in-canvas symbol palette.
    symbols: &'a [String],
    /// Typed VCD path field of the centre waveform panel.
    waveform_vcd_path_input: Option<&'a Entity<InputState>>,
    /// Typed VCD export path field of the centre waveform panel.
    waveform_vcd_export_path_input: Option<&'a Entity<InputState>>,
    /// Typed export threshold field of the centre waveform panel.
    waveform_vcd_export_threshold_input: Option<&'a Entity<InputState>>,
    /// Last VCD import error, rendered under the centre panel controls.
    waveform_error: Option<&'a str>,
    /// Last VCD export error, rendered under the centre panel controls.
    waveform_export_error: Option<&'a str>,
    /// Confirmation of the last successful VCD export.
    waveform_export_confirmation: Option<&'a str>,
    /// Typed CSV export path field of the centre waveform panel.
    waveform_csv_export_path_input: Option<&'a Entity<InputState>>,
    /// Typed PNG export path field of the centre waveform panel.
    waveform_png_export_path_input: Option<&'a Entity<InputState>>,
    /// Last CSV export error, rendered under the centre panel controls.
    waveform_csv_export_error: Option<&'a str>,
    /// Confirmation of the last successful CSV export.
    waveform_csv_export_confirmation: Option<&'a str>,
    /// Last PNG export error, rendered under the centre panel controls.
    waveform_png_export_error: Option<&'a str>,
    /// Confirmation of the last successful PNG export.
    waveform_png_export_confirmation: Option<&'a str>,
    /// Whether a project root is open (automatic VCD persist applies).
    project_open: bool,
    /// Press-drag-release wire gesture in progress, for its preview.
    wire_drag: Option<WireDrag>,
    /// Inline label editor open on the schematic canvas, if any.
    label_edit: Option<LabelEdit>,
    /// Text field backing the inline label editor.
    label_input: Option<&'a Entity<InputState>>,
    /// Explicitly loaded display resources colouring the layout canvas.
    display_resources: Option<&'a DisplayResources>,
}

/// Centre canvas: the open layout and/or schematic, else the DRC
/// explanation, else the waveform panel, else the empty state.
///
/// When both a schematic and a layout are open they render side by side, so a
/// cross-probe can be seen in both views at once.
fn canvas(panels: CanvasPanels<'_>, cx: &mut Context<Workbench>) -> impl IntoElement {
    let CanvasPanels {
        schematic,
        layout,
        symbol,
        waveform,
        markers,
        marker_selected,
        marker_layout,
        probe,
        viewport,
        marquee,
        pending_pin,
        mode,
        measure,
        highlights,
        flight_net,
        symbols,
        waveform_vcd_path_input,
        waveform_vcd_export_path_input,
        waveform_vcd_export_threshold_input,
        waveform_error,
        waveform_export_error,
        waveform_export_confirmation,
        waveform_csv_export_path_input,
        waveform_png_export_path_input,
        waveform_csv_export_error,
        waveform_csv_export_confirmation,
        waveform_png_export_error,
        waveform_png_export_confirmation,
        project_open,
        wire_drag,
        label_edit,
        label_input,
        display_resources,
    } = panels;

    let area = div()
        .id("canvas-area")
        .test_support()
        .role(Role::Main)
        .aria_label("Engineering canvas")
        .flex_grow(1.0)
        .relative()
        .overflow_hidden()
        .bg(ds::canvas_background())
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(
                |this: &mut Workbench,
                 event: &MouseDownEvent,
                 window: &mut Window,
                 cx: &mut Context<Workbench>| {
                    // A text field inside the canvas (waveform panel path
                    // fields, the inline label editor) has just taken
                    // focus on this press; the shell must not steal it
                    // back, or typed text would never reach the field.
                    // Any other press still focuses the shell, so canvas
                    // shortcuts (Escape to cancel a drag, arrows to nudge)
                    // keep working.
                    if !this.canvas_input_focused(window, cx) {
                        this.focus_shell(window, cx);
                    }
                    let local = this.canvas_local(event.position);
                    this.last_canvas_position = Some(local);
                    let active = this.canvas_at(event.position);
                    if this.active_canvas != active {
                        this.active_canvas = active;
                        this.measure_start = None;
                        this.measure_end = None;
                    }
                    // Double-clicking empty schematic canvas in Select mode
                    // opens the inline net-label editor there. `click_count`
                    // is the real gpui mouse-down field; a press on an
                    // instance, a pin, or an existing label never opens it.
                    if event.click_count >= 2
                        && this.mode() == CanvasMode::Select
                        && active == ActiveCanvas::Schematic
                    {
                        let scene = this.canvas_to_scene(event.position);
                        let empty = this.schematic.as_ref().is_some_and(|canvas| {
                            canvas.scene.hit_test(scene.0, scene.1).is_none()
                                && canvas.scene.bus_glyph_at(scene.0, scene.1).is_none()
                                && this.pin_at_scene(scene).is_none()
                                && !canvas.scene.labels().iter().any(|label| {
                                    let anchor = label.position();
                                    scene.0 >= anchor.x
                                        && scene.0 <= anchor.x + label.net().len() as f32 * 8.0
                                        && scene.1 >= anchor.y - 2.0
                                        && scene.1 <= anchor.y + 16.0
                                })
                        });
                        if empty {
                            this.open_label_edit(scene, window, cx);
                        }
                    }
                    if this.mode() == CanvasMode::Measure {
                        let engineering = this.engineering_at(active, local.0, local.1);
                        let point = MeasurePoint { local, engineering };
                        if this.measure_start.is_none() || this.measure_end.is_some() {
                            this.measure_start = Some(point);
                            this.measure_end = None;
                        } else {
                            this.measure_end = Some(point);
                        }
                    }
                    // Draw presses land on the layout canvas: they begin a
                    // rectangle drag, append a path/polygon vertex (a
                    // double-click press finishes instead), or place a via.
                    if active == ActiveCanvas::Layout && this.layout_draw_active() {
                        this.begin_layout_draw(event.position, event.click_count, cx);
                    }
                    // Place presses place the armed PCell at the snapped
                    // point (one revision, or the named error).
                    if active == ActiveCanvas::Layout && this.layout_place_active() {
                        this.begin_layout_pcell(event.position, event.click_count, cx);
                    }
                    cx.notify();
                },
            ),
        )
        // Drag tracking lives on the canvas-area ancestor so moves and
        // releases are seen wherever they cross instance boxes (the same
        // bubbling the marquee and focus handling already rely on).
        .on_mouse_move(cx.listener(
            |this: &mut Workbench,
             event: &MouseMoveEvent,
             _: &mut Window,
             cx: &mut Context<Workbench>| {
                if this.drag_move.is_some() {
                    this.update_drag_move(event.position);
                    cx.notify();
                } else if this.wire_drag.is_some() {
                    this.update_wire_drag(event.position);
                    cx.notify();
                } else if (this.layout_draw_active() && this.update_layout_draw(event.position))
                    || (this.layout_place_active() && this.update_layout_pcell(event.position))
                {
                    cx.notify();
                }
            },
        ))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(
                |this: &mut Workbench,
                 event: &MouseUpEvent,
                 _: &mut Window,
                 cx: &mut Context<Workbench>| {
                    let mut changed = false;
                    if this.drag_move.is_some() {
                        this.finish_drag_move(event.position);
                        changed = true;
                    }
                    if this.wire_drag.is_some() {
                        this.finish_wire_drag(event.position);
                        changed = true;
                    }
                    if this.layout_draw_active()
                        && this
                            .layout
                            .as_ref()
                            .is_some_and(|canvas| canvas.draw_drag.is_some())
                    {
                        this.finish_layout_draw_drag(event.position, cx);
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                },
            ),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(
                |this: &mut Workbench,
                 event: &MouseUpEvent,
                 _: &mut Window,
                 cx: &mut Context<Workbench>| {
                    let mut changed = false;
                    if this.drag_move.is_some() {
                        this.finish_drag_move(event.position);
                        changed = true;
                    }
                    if this.wire_drag.is_some() {
                        this.finish_wire_drag(event.position);
                        changed = true;
                    }
                    if this.layout_draw_active()
                        && this
                            .layout
                            .as_ref()
                            .is_some_and(|canvas| canvas.draw_drag.is_some())
                    {
                        this.finish_layout_draw_drag(event.position, cx);
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                },
            ),
        )
        .on_scroll(cx.listener(
            |this: &mut Workbench,
             event: &ScrollEvent,
             _: &mut Window,
             cx: &mut Context<Workbench>| {
                let delta = match event.delta {
                    gpui_kit::ScrollDelta::Lines(lines) => lines.y,
                    gpui_kit::ScrollDelta::Pixels(pixels) => {
                        f32::from(pixels.y) / metrics.canvas_height
                    }
                };
                if delta > 0.0 {
                    this.zoom(ds::zoom::STEP);
                } else if delta < 0.0 {
                    this.zoom(1.0 / ds::zoom::STEP);
                }
                cx.notify();
            },
        ))
        .child(engineering_grid(viewport, cx));
    let area = match mode {
        CanvasMode::Select => area.cursor_default(),
        CanvasMode::Move => area.cursor_move(),
        CanvasMode::Wire
        | CanvasMode::Measure
        | CanvasMode::Probe
        | CanvasMode::Draw
        | CanvasMode::Place => area.cursor_crosshair(),
    };

    let mut row = div().flex().flex_row().items_start().size_full();
    let mut has_canvas = false;
    if let Some(schematic) = schematic {
        has_canvas = true;
        let column = div()
            .relative()
            .flex_grow(1.0)
            .h(gpui_kit::px(metrics.canvas_height));
        let mut column = schematic_content(
            column,
            schematic,
            probe,
            viewport,
            pending_pin,
            highlights,
            cx,
        );
        if !symbols.is_empty() {
            column = column.child(symbol_palette(schematic, symbols, cx));
        }
        row = row.child(column);
    }
    if let Some(layout) = layout {
        has_canvas = true;
        row = row.child(layout_canvas(
            layout,
            markers,
            marker_selected,
            marker_layout,
            probe,
            highlights,
            flight_net,
            display_resources,
            cx,
        ));
    }
    if let Some(symbol) = symbol {
        has_canvas = true;
        row = row.child(symbol_canvas(symbol, cx));
    }

    let mut area = if has_canvas {
        area.child(row)
    } else if !markers.is_empty() {
        // The marker list is still usable without a canvas to overlay.
        area.flex().items_center().justify_center().child(
            Label::new(format!(
                "{} markers loaded \u{2014} no layout is open; open a layout to see markers",
                markers.len()
            ))
            .id("drc-canvas-empty")
            .text_size(gpui_kit::px(type_.label))
            .text_color(ink(palette.muted)),
        )
    } else if let Some(waveform) = waveform {
        area.child(waveform_panel(
            WaveformPanels {
                view: waveform,
                vcd_path: waveform_vcd_path_input,
                vcd_error: waveform_error,
                vcd_export_path: waveform_vcd_export_path_input,
                vcd_export_threshold: waveform_vcd_export_threshold_input,
                vcd_export_error: waveform_export_error,
                vcd_export_confirmation: waveform_export_confirmation,
                csv_export_path: waveform_csv_export_path_input,
                png_export_path: waveform_png_export_path_input,
                csv_export_error: waveform_csv_export_error,
                csv_export_confirmation: waveform_csv_export_confirmation,
                png_export_error: waveform_png_export_error,
                png_export_confirmation: waveform_png_export_confirmation,
                project_open,
            },
            cx,
        ))
    } else {
        area.child(empty_state(
            "canvas-empty",
            "No design open",
            CANVAS_PLACEHOLDER,
        ))
    };

    if let Some(marquee) = marquee {
        area = area.child(marquee_overlay(viewport, marquee));
    }
    if let Some((start, end)) = measure {
        area = area.child(measure_overlay(start, end));
    }
    if let Some(drag) = &wire_drag
        && let Some(schematic) = schematic
        && let Some(anchor) = schematic.scene.pin_anchor(&drag.from.0, drag.from.1)
    {
        area = area.child(wire_drag_overlay(
            anchor,
            ScenePoint::new(drag.current.0, drag.current.1),
            viewport,
        ));
    }
    if let (Some(edit), Some(input)) = (&label_edit, label_input) {
        area = area.child(label_editor(edit, input, cx));
    }
    area
}

/// Rubber-band preview of a press-drag-release wire gesture: the
/// orthogonal polyline from the pressed pin to the pointer.
fn wire_drag_overlay(
    from: ScenePoint,
    to: ScenePoint,
    viewport: CanvasViewport,
) -> impl IntoElement {
    let mut preview = div()
        .id("wire-drag-preview")
        .test_support()
        .absolute()
        .top(gpui_kit::px(space.zero))
        .left(gpui_kit::px(space.zero))
        .size_full();
    let points = orthogonal_wire_points(from, to);
    for pair in points.windows(2) {
        let (x1, y1) = viewport.map(pair[0].x, pair[0].y);
        let (x2, y2) = viewport.map(pair[1].x, pair[1].y);
        preview = preview.child(
            div()
                .absolute()
                .left(gpui_kit::px(x1.min(x2)))
                .top(gpui_kit::px(y1.min(y2)))
                .w(gpui_kit::px((x2 - x1).abs().max(space.hairline * 2.0)))
                .h(gpui_kit::px((y2 - y1).abs().max(space.hairline * 2.0)))
                .bg(ink(palette.warning)),
        );
    }
    preview
}

/// Inline net-label editor: a text field at the double-clicked point with
/// commit/cancel buttons. Enter commits and Escape cancels (handled on
/// the container and again at the shell, both guarded by taking the
/// editor state exactly once).
fn label_editor(
    edit: &LabelEdit,
    input: &Entity<InputState>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    div()
        .id("schematic-label-editor")
        .test_support()
        .absolute()
        .left(gpui_kit::px(edit.local.0))
        .top(gpui_kit::px(edit.local.1))
        .flex()
        .flex_row()
        .items_center()
        .gap(gpui_kit::px(space.xs))
        .p(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.md))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border_strong))
        .bg(ink(palette.panel_raised))
        .on_key_down(cx.listener(
            |this: &mut Workbench,
             event: &KeyDownEvent,
             window: &mut Window,
             cx: &mut Context<Workbench>| {
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.cancel_label_edit();
                        cx.notify();
                    }
                    "enter" => {
                        this.commit_label_edit(window, cx);
                        cx.notify();
                    }
                    _ => {}
                }
            },
        ))
        .child(
            div()
                .w(gpui_kit::px(160.0))
                .h(gpui_kit::px(metrics.field_height))
                .child(
                    Input::new(input)
                        .id("schematic-label-input")
                        .aria_label("Label net name"),
                ),
        )
        .child(
            Button::new("schematic-label-commit")
                .label("Add label")
                .compact()
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.commit_label_edit(window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(
            Button::new("schematic-label-cancel")
                .label("Cancel")
                .compact()
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.cancel_label_edit();
                        cx.notify();
                    },
                )),
        )
}

/// L-shaped ruler between two clicked points with a numeric readout.
fn measure_overlay(start: MeasurePoint, end: MeasurePoint) -> impl IntoElement {
    let (x1, y1) = start.local;
    let (x2, y2) = end.local;
    div()
        .absolute()
        .top(gpui_kit::px(space.zero))
        .left(gpui_kit::px(space.zero))
        .size_full()
        // Horizontal leg.
        .child(
            div()
                .absolute()
                .left(gpui_kit::px(x1.min(x2)))
                .top(gpui_kit::px(y1))
                .w(gpui_kit::px((x2 - x1).abs().max(space.hairline)))
                .h(gpui_kit::px(space.hairline))
                .bg(ink(palette.warning)),
        )
        // Vertical leg.
        .child(
            div()
                .absolute()
                .left(gpui_kit::px(x2))
                .top(gpui_kit::px(y1.min(y2)))
                .w(gpui_kit::px(space.hairline))
                .h(gpui_kit::px((y2 - y1).abs().max(space.hairline)))
                .bg(ink(palette.warning)),
        )
        // End ticks.
        .child(
            div()
                .absolute()
                .left(gpui_kit::px(x1 - space.xs))
                .top(gpui_kit::px(y1 - space.xs))
                .w(gpui_kit::px(space.md))
                .h(gpui_kit::px(space.md))
                .rounded(gpui_kit::px(radii.full))
                .border(gpui_kit::px(space.hairline))
                .border_color(ink(palette.warning)),
        )
        .child(
            div()
                .absolute()
                .left(gpui_kit::px(x2 - space.xs))
                .top(gpui_kit::px(y2 - space.xs))
                .w(gpui_kit::px(space.md))
                .h(gpui_kit::px(space.md))
                .rounded(gpui_kit::px(radii.full))
                .border(gpui_kit::px(space.hairline))
                .border_color(ink(palette.warning)),
        )
        .child(
            Label::new(measure_text(start.engineering, end.engineering))
                .id("measure-readout")
                .absolute()
                .left(gpui_kit::px(x2 + space.sm))
                .top(gpui_kit::px(y2 + space.sm))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.warning)),
        )
}

/// Engineering grid behind canvas content.
///
/// It is the bottom layer, so it is also the rubber-band surface: clicks on
/// real content hit the content first. Grid lines track the viewport, so
/// zooming and panning move the paper with the drawing.
fn engineering_grid(viewport: CanvasViewport, cx: &mut Context<Workbench>) -> impl IntoElement {
    let step = metrics.grid_step * viewport.zoom;
    let pan = (viewport.pan_x, viewport.pan_y);
    let major_every = metrics.grid_major_every;
    div()
        .id("canvas-grid")
        .test_support()
        .aria_label("Canvas grid")
        .absolute()
        .top(gpui_kit::px(space.zero))
        .left(gpui_kit::px(space.zero))
        .size_full()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(
                |this: &mut Workbench,
                 event: &MouseDownEvent,
                 _: &mut Window,
                 cx: &mut Context<Workbench>| {
                    // Band selection belongs to the Select tool.
                    if this
                        .schematic
                        .as_ref()
                        .is_some_and(|canvas| canvas.mode == CanvasMode::Select)
                    {
                        let position = this.canvas_to_scene(event.position);
                        this.marquee = Some(Marquee {
                            start: position,
                            current: position,
                        });
                    }
                    cx.notify();
                },
            ),
        )
        .on_mouse_move(cx.listener(
            |this: &mut Workbench,
             event: &MouseMoveEvent,
             _: &mut Window,
             cx: &mut Context<Workbench>| {
                let position = this.canvas_to_scene(event.position);
                if let Some(marquee) = this.marquee.as_mut() {
                    marquee.current = position;
                    cx.notify();
                }
            },
        ))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(
                |this: &mut Workbench,
                 event: &MouseUpEvent,
                 _: &mut Window,
                 cx: &mut Context<Workbench>| {
                    if let Some(marquee) = this.marquee.take() {
                        let (_, _, width, height) = marquee.rect();
                        let dragged = width > space.half || height > space.half;
                        if let Some(canvas) = this.schematic.as_mut()
                            && dragged
                        {
                            let names: Vec<String> = canvas
                                .scene
                                .instances()
                                .iter()
                                .filter(|instance| {
                                    let rect = instance.rect();
                                    marquee.intersects(rect.x, rect.y, rect.width, rect.height)
                                })
                                .map(|instance| instance.name().to_string())
                                .collect();
                            canvas.selected_pins.clear();
                            if event.modifiers.shift {
                                canvas.selected.extend(names);
                            } else {
                                canvas.selected.clear();
                                canvas.selected.extend(names);
                            }
                        }
                    }
                    cx.notify();
                },
            ),
        )
        .child(
            paint_canvas(
                |bounds, _, _| bounds,
                move |bounds, canvas_bounds, window, _| {
                    let _ = canvas_bounds;
                    paint_grid(bounds, step, pan, major_every, window);
                },
            )
            .absolute()
            .top(gpui_kit::px(space.zero))
            .left(gpui_kit::px(space.zero))
            .size_full(),
        )
}

/// Paints minor and major grid rules across `bounds`.
fn paint_grid(
    bounds: Bounds<gpui_kit::Pixels>,
    step: f32,
    pan: (f32, f32),
    major_every: u32,
    window: &mut Window,
) {
    // Below a couple of pixels the grid is noise, not structure.
    if !step.is_finite() || step < space.half {
        return;
    }
    let major = step * major_every as f32;
    let right = bounds.origin.x + bounds.size.width;
    let bottom = bounds.origin.y + bounds.size.height;
    let mut x = bounds.origin.x + gpui_kit::px(pan.0.rem_euclid(step));
    while x <= right {
        let index = ((f32::from(x - bounds.origin.x) - pan.0) / step).round() as i64;
        let color = if index.rem_euclid(i64::from(major_every)) == 0 {
            palette.grid_major
        } else {
            palette.grid_minor
        };
        window.paint_quad(quad(
            Bounds::new(
                point(x, bounds.origin.y),
                size(gpui_kit::px(space.hairline), bounds.size.height),
            ),
            gpui_kit::Corners::default(),
            ink(color),
            gpui_kit::Edges::default(),
            wash(color, 0),
            gpui_kit::BorderStyle::Solid,
        ));
        x += gpui_kit::px(step);
    }
    let mut y = bounds.origin.y + gpui_kit::px(pan.1.rem_euclid(step));
    while y <= bottom {
        let index = ((f32::from(y - bounds.origin.y) - pan.1) / step).round() as i64;
        let color = if index.rem_euclid(i64::from(major_every)) == 0 {
            palette.grid_major
        } else {
            palette.grid_minor
        };
        window.paint_quad(quad(
            Bounds::new(
                point(bounds.origin.x, y),
                size(bounds.size.width, gpui_kit::px(space.hairline)),
            ),
            gpui_kit::Corners::default(),
            ink(color),
            gpui_kit::Edges::default(),
            wash(color, 0),
            gpui_kit::BorderStyle::Solid,
        ));
        y += gpui_kit::px(step);
    }
    let _ = major;
}

/// Rubber-band rectangle over the canvas.
fn marquee_overlay(viewport: CanvasViewport, marquee: Marquee) -> impl IntoElement {
    let (x, y, width, height) = marquee.rect();
    let (left, top) = viewport.map(x, y);
    div()
        .id("canvas-marquee")
        .test_support()
        .absolute()
        .left(gpui_kit::px(left))
        .top(gpui_kit::px(top))
        .w(gpui_kit::px(viewport.map_len(width).max(space.hairline)))
        .h(gpui_kit::px(viewport.map_len(height).max(space.hairline)))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(palette.accent))
        .bg(wash(palette.accent, ds::alpha::FAINT))
}

/// Paints the schematic into `area`: wires first so instance boxes paint over
/// them, each clickable to cross-probe its net or instance.
fn schematic_content(
    mut area: gpui_kit::Div,
    schematic: &SchematicCanvas,
    probe: Option<&CrossProbe>,
    viewport: CanvasViewport,
    pending_pin: Option<&(String, usize)>,
    highlights: &HighlightGroups,
    cx: &mut Context<Workbench>,
) -> gpui_kit::Div {
    for (index, wire) in schematic.scene.wires().iter().enumerate() {
        let probed = probe.is_some_and(|probe| probe.labels.contains(wire.net()));
        area = area.child(wire_segment(wire, index, probed, viewport, highlights, cx));
    }
    for instance in schematic.scene.instances() {
        let selected = schematic.is_selected(instance.name());
        let probed = probe.is_some_and(|probe| probe.instances.contains(instance.name()));
        area = area.child(instance_box(
            instance,
            selected,
            probed,
            viewport,
            pending_pin,
            &schematic.selected_pins,
            highlights,
            cx,
        ));
    }
    // Bus glyphs paint over the instance edges they bundle (their bars
    // sit just outside the boxes), below the net labels.
    for (index, glyph) in schematic.scene.bus_glyphs().iter().enumerate() {
        let probed = probe.is_some_and(|probe| {
            glyph
                .terminals()
                .iter()
                .any(|terminal| probe.labels.contains(terminal))
        });
        area = area.child(bus_glyph_element(
            glyph,
            index,
            schematic.bus_glyph_selected(glyph),
            probed,
            viewport,
            highlights,
            cx,
        ));
    }
    // Labels paint last so their text stays readable over boxes and wires.
    // Like wire segments they take cross-probe/highlight colouring from
    // their net name; in Select mode a click selects the label.
    for (index, label) in schematic.scene.labels().iter().enumerate() {
        let probed = probe.is_some_and(|probe| probe.labels.contains(label.net()));
        area = area.child(net_label(
            label,
            index,
            schematic.selected_label == Some(index),
            probed,
            viewport,
            highlights,
            cx,
        ));
    }
    area
}

/// One net label at its IR anchor position: the net name as text, coloured
/// by highlight group or cross-probe exactly like a wire segment of the
/// same net, and dimmed while an unrelated highlight group is active.
///
/// The gpui-kit `Label` element has no click handler, so the text sits in
/// a clickable wrapper (sized from the net name) that selects the label
/// in Select mode; the wrapper also carries the selected state.
fn net_label(
    label: &SceneLabel,
    index: usize,
    selected: bool,
    cross_probed: bool,
    viewport: CanvasViewport,
    highlights: &HighlightGroups,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let position = label.position();
    let (x, y) = viewport.map(position.x, position.y);
    let group = highlights.group_of(label.net());
    let dimmed = !highlights.is_empty() && group.is_none();
    let color = match group {
        Some(group) => highlights.color(group),
        None if cross_probed => palette.probe,
        None if selected => palette.selection_border,
        None => palette.text,
    };
    let width = (label.net().chars().count() as f32 * 7.0 + 8.0).max(16.0);
    let click_index = index;
    let mut element = div()
        .id(format!("schematic-label-hit-{index}"))
        .test_support()
        .role(Role::Button)
        .aria_label(format!("label {}", label.net()))
        .aria_selected(selected)
        .cursor_pointer()
        .absolute()
        .left(gpui_kit::px(x))
        .top(gpui_kit::px(y))
        .w(gpui_kit::px(viewport.map_len(width)))
        .h(gpui_kit::px(viewport.map_len(18.0)))
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  window: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.focus_shell(window, cx);
                if this.mode() == CanvasMode::Select {
                    this.select_label(click_index);
                }
                cx.notify();
            },
        ))
        .child(
            Label::new(label.net().to_string())
                .id(format!("schematic-label-{index}"))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(color)),
        );
    if selected {
        element = element
            .border(gpui_kit::px(space.hairline))
            .border_color(ink(palette.selection_border));
    }
    if dimmed {
        element = element.opacity(ds::opacity::DIM);
    }
    element
}

/// One bus glyph: the thick bar spanning a run of bit pins at its
/// instance edge, with its `base[hi:lo]` label just outside the bar.
///
/// Colouring follows the wires: highlight-group colour when a group
/// names any of the glyph's bit nets, cross-probe amber when a probed
/// label matches one, and the design-system pin token (the same source
/// as the draw-list bus colour) otherwise. In Select mode clicking the
/// bar pin-selects all of its bit pins; in Probe mode it cross-probes
/// all of its bit nets (see `probe_bus_glyph`); in Move mode pressing
/// the bar starts dragging its instance. The individual pin dots keep
/// their own clicks (Wire arms a pin, Probe highlights its one net,
/// Select pin-selects just that pin).
fn bus_glyph_element(
    glyph: &SceneBusGlyph,
    index: usize,
    selected: bool,
    cross_probed: bool,
    viewport: CanvasViewport,
    highlights: &HighlightGroups,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let rect = glyph.rect();
    let (x, y) = viewport.map(rect.x, rect.y);
    let group = glyph
        .terminals()
        .iter()
        .find_map(|terminal| highlights.group_of(terminal));
    let dimmed = !highlights.is_empty() && group.is_none();
    let color = match group {
        Some(group) => highlights.color(group),
        None if selected => palette.selection_border,
        None if cross_probed => palette.probe,
        None => palette.pin,
    };
    let label_position = glyph.label_position();
    let label_left = viewport.map_len(label_position.x - rect.x);
    let label_top = viewport.map_len(label_position.y - rect.y);
    let click_index = index;
    let drag_instance = glyph.instance().to_string();
    let mut element = div()
        .id(format!("schematic-bus-glyph-{index}"))
        .test_support()
        .role(Role::Button)
        .aria_label(format!("bus {} on {}", glyph.label(), glyph.instance()))
        .aria_selected(selected)
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(
                move |this: &mut Workbench,
                      event: &MouseDownEvent,
                      window: &mut Window,
                      cx: &mut Context<Workbench>| {
                    this.focus_shell(window, cx);
                    if this.mode() == CanvasMode::Move {
                        this.begin_drag_move(&drag_instance, event.position);
                        cx.notify();
                    }
                },
            ),
        )
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  window: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.focus_shell(window, cx);
                match this.mode() {
                    CanvasMode::Select => this.select_bus_glyph(click_index),
                    CanvasMode::Probe => this.probe_bus_glyph(click_index),
                    _ => {}
                }
                cx.notify();
            },
        ))
        .absolute()
        .left(gpui_kit::px(x))
        .top(gpui_kit::px(y))
        .w(gpui_kit::px(
            viewport.map_len(rect.width).max(space.hairline),
        ))
        .h(gpui_kit::px(
            viewport.map_len(rect.height).max(space.hairline),
        ))
        .bg(ink(color))
        .child(
            div()
                .id(format!("schematic-bus-glyph-{index}-label-box"))
                .absolute()
                .left(gpui_kit::px(label_left))
                .top(gpui_kit::px(label_top))
                .bg(ink(palette.panel_raised))
                .child(
                    Label::new(glyph.label().to_string())
                        .id(format!("schematic-bus-glyph-{index}-label"))
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(if group.is_some() || selected || cross_probed {
                            color
                        } else {
                            palette.text
                        })),
                ),
        );
    if selected || cross_probed || group.is_some() {
        element = element
            .border(gpui_kit::px(space.hairline * metrics.stroke_strong))
            .border_color(ink(color));
    }
    if let Some(group) = group {
        element = element.aria_description(format!("highlight group {group}"));
    } else if dimmed {
        element = element.aria_description("dimmed").opacity(ds::opacity::DIM);
    }
    element
}

/// In-canvas symbol palette: one entry per stored symbol. Placing an entry
/// creates a subcircuit instance whose terminals are the symbol's pins.
fn symbol_palette(
    schematic: &SchematicCanvas,
    symbols: &[String],
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let editable = schematic.session.is_some();
    let mut list = div()
        .id("symbol-palette")
        .test_support()
        .role(Role::Toolbar)
        .aria_label("Symbol palette")
        .absolute()
        .left(gpui_kit::px(space.md))
        .top(gpui_kit::px(space.md))
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline))
        .p(gpui_kit::px(space.xs))
        .rounded(gpui_kit::px(radii.md))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border_strong))
        .bg(ink(palette.panel_raised))
        .child(
            Label::new("Symbols")
                .id("symbol-palette-label")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
        );
    for symbol in symbols {
        let name = symbol.clone();
        list = list.child(
            Button::new(SharedString::from(format!("symbol-palette-{name}")))
                .label(name.clone())
                .compact()
                .tooltip(format!("Place {name} from its symbol pins"))
                .disabled(!editable)
                .on_click(cx.listener(
                    move |this: &mut Workbench,
                          _: &ClickEvent,
                          _: &mut Window,
                          cx: &mut Context<Workbench>| {
                        this.place_symbol(&name);
                        cx.notify();
                    },
                )),
        );
    }
    list
}

/// Layout canvas: absolutely positioned, clickable shape boxes in draw order,
/// then the DRC marker overlays on top.
///
/// XL flight lines for `flight_net` (the currently probed net, and only
/// that net) paint as dashed segments over the shapes and under the
/// markers. They are derived from the scene itself
/// ([`LayoutScene::flight_lines`]), whose anchors already went through the
/// viewport mapping, so zoom and pan move them with the shapes; with no
/// probed net — or fewer than two anchors — nothing is painted.
#[allow(clippy::too_many_arguments)]
fn layout_canvas(
    canvas: &LayoutCanvas,
    markers: &MarkerDb,
    marker_selected: Option<MarkerId>,
    marker_layout: Option<&str>,
    probe: Option<&CrossProbe>,
    highlights: &HighlightGroups,
    flight_net: Option<&str>,
    display_resources: Option<&DisplayResources>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let mut area = div()
        .id("layout-canvas")
        .test_support()
        .role(Role::Group)
        .aria_label("Layout canvas")
        .relative()
        .w(gpui_kit::px(metrics.canvas_width))
        .h(gpui_kit::px(metrics.canvas_height))
        .bg(ink(palette.canvas))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border));

    area = area.on_click(cx.listener(
        |this: &mut Workbench,
         event: &ClickEvent,
         window: &mut Window,
         cx: &mut Context<Workbench>| {
            this.focus_shell(window, cx);
            // In Draw mode a click is a drawing press, never a selection;
            // in Place mode the press already placed the armed PCell.
            if this.layout_draw_active() || this.layout_place_active() {
                return;
            }
            this.cycle_layout_selection(event.position(), event.modifiers().shift);
            cx.notify();
        },
    ));

    for (index, shape) in canvas.scene.shapes().iter().enumerate() {
        // The layer palette hides layers without changing the scene, so
        // shape indices (and their element ids) stay stable.
        if canvas
            .hidden_layers
            .contains(&(shape.layer(), shape.datatype()))
        {
            continue;
        }
        let is_selected = canvas
            .selected_entries()
            .iter()
            .any(|selection| match selection {
                LayoutSelection::Shape(key) => *key == shape.key(),
                LayoutSelection::Instance(path) => shape.instance_path().starts_with(path),
            });
        let probed = probe.is_some_and(|probe| probe.shapes.contains(&shape.key()));
        area = area.child(layout_shape(
            shape,
            index,
            is_selected,
            probed,
            highlights,
            display_resources,
        ));
    }

    // Draw previews paint over the committed shapes but under markers:
    // the snapped rectangle rubber band, and the live path/polygon
    // polyline (one segment per pair of collected vertices, a dot per
    // vertex, and a rubber segment from the last vertex to the pointer).
    if let Some(drag) = canvas.draw_drag {
        let (min_x, min_y, max_x, max_y) = drag.bounds();
        if let Ok(rect) = LayoutRect::new(min_x, min_y, max_x, max_y)
            && let Some(screen) = canvas.viewport.screen_rect(rect)
        {
            area = area.child(
                div()
                    .id("draw-preview-rect")
                    .test_support()
                    .role(Role::Group)
                    .aria_label("rectangle draw preview")
                    .absolute()
                    .left(gpui_kit::px(screen.x))
                    .top(gpui_kit::px(screen.y))
                    .w(gpui_kit::px(screen.width.max(space.hairline)))
                    .h(gpui_kit::px(screen.height.max(space.hairline)))
                    .border(gpui_kit::px(space.hairline * metrics.stroke_strong))
                    .border_color(ink(palette.accent))
                    .bg(wash(palette.accent, ds::alpha::FAINT)),
            );
        }
    }
    if !canvas.draw_points.is_empty() {
        let mut preview_points: Vec<(f32, f32)> = canvas
            .draw_points
            .iter()
            .map(|point| layout_screen_point(canvas.viewport, *point))
            .collect();
        if let Some(cursor) = canvas.draw_cursor {
            let cursor_screen = layout_screen_point(canvas.viewport, cursor);
            if preview_points.last() != Some(&cursor_screen) {
                preview_points.push(cursor_screen);
            }
        }
        for (index, pair) in preview_points.windows(2).enumerate() {
            area = area.child(draw_segment(
                pair[0],
                pair[1],
                format!("draw-preview-segment-{index}"),
            ));
        }
        for (index, point) in canvas.draw_points.iter().enumerate() {
            let (x, y) = layout_screen_point(canvas.viewport, *point);
            area = area.child(
                div()
                    .id(format!("draw-preview-point-{index}"))
                    .test_support()
                    .role(Role::Group)
                    .aria_label(format!("draw vertex {index}"))
                    .absolute()
                    .left(gpui_kit::px(x - space.xs))
                    .top(gpui_kit::px(y - space.xs))
                    .w(gpui_kit::px(space.md))
                    .h(gpui_kit::px(space.md))
                    .rounded(gpui_kit::px(radii.full))
                    .border(gpui_kit::px(space.hairline))
                    .border_color(ink(palette.accent))
                    .bg(ink(palette.panel_raised)),
            );
        }
    }

    // PCell ghost preview: while a placement is armed, the generated top
    // cell's bounds paint at the snapped cursor. The preview evaluation is
    // direct (registry only, no cache writes) so rendering stays pure; the
    // placement click re-evaluates through PcellCache. Invalid parameters
    // simply show no ghost — the click then surfaces the PCell error.
    if let Some(screen) = pcell_preview_rect(canvas, cx)
        && let Some(choice) = canvas.pcell
    {
        area = area.child(
            div()
                .id("pcell-preview")
                .test_support()
                .role(Role::Group)
                .aria_label(format!("PCell {} placement preview", choice.name()))
                .absolute()
                .left(gpui_kit::px(screen.x))
                .top(gpui_kit::px(screen.y))
                .w(gpui_kit::px(screen.width.max(space.hairline)))
                .h(gpui_kit::px(screen.height.max(space.hairline)))
                .border(gpui_kit::px(space.hairline * metrics.stroke_strong))
                .border_color(ink(palette.accent))
                .bg(wash(palette.accent, ds::alpha::FAINT)),
        );
    }

    // XL flight lines: dashed segments over the shapes for the probed net
    // only. The colour is a design-system token — the net's highlight-group
    // colour when grouped, else the cross-probe token. Anchors come from
    // the viewport-mapped scene, so zoom/pan are respected.
    if let Some(net) = flight_net {
        let color = highlights
            .group_of(net)
            .map(|group| highlights.color(group))
            .unwrap_or(palette.probe);
        for (line_index, line) in canvas.scene.flight_lines(net).iter().enumerate() {
            for (dash_index, (from, to)) in line.dashes().into_iter().enumerate() {
                area = area.child(flight_dash(from, to, line_index, dash_index, net, color));
            }
        }
    }

    // Markers are absolute database-unit rectangles, so they map through the
    // same viewport as the flattened shapes. Only DRC markers of the open
    // layout's report are overlaid; the list stays available otherwise.
    if marker_layout == canvas_layout_name(canvas) {
        for (index, marker) in markers.markers().iter().enumerate() {
            if marker.source != MarkerSource::Drc {
                continue;
            }
            let Some(MarkerGeometry::Rect {
                min_x,
                min_y,
                max_x,
                max_y,
            }) = marker.geometry
            else {
                continue;
            };
            let Ok(rect) = LayoutRect::new(min_x, min_y, max_x, max_y) else {
                continue;
            };
            if let Some(rect) = canvas.viewport.screen_rect(rect) {
                area = area.child(drc_marker_overlay(
                    index,
                    rect,
                    marker_selected == Some(marker.id),
                    &marker_row_text(index, marker),
                ));
            }
        }
    }
    area
}

/// Canvas rectangle of the armed PCell's generated bounds at the snapped
/// cursor, for the ghost preview; `None` when nothing is armed, the cursor
/// has not moved over the canvas yet, or the parameters do not evaluate.
fn pcell_preview_rect(canvas: &LayoutCanvas, cx: &mut Context<Workbench>) -> Option<CanvasRect> {
    if canvas.mode != CanvasMode::Place {
        return None;
    }
    let choice = canvas.pcell?;
    let cursor = canvas.pcell_cursor?;
    let form = canvas
        .session
        .as_ref()
        .and_then(|session| session.form.as_ref());
    let parameters = pcell_parameter_map(form, choice, cx);
    let registry = builtin_pcell_registry().ok()?;
    let fragment = registry.evaluate(choice.name(), &parameters).ok()?;
    let bounds = pcell_top_bounds(&fragment)?;
    let rect = LayoutRect::new(
        cursor.0.checked_add(bounds.min_x)?,
        cursor.1.checked_add(bounds.min_y)?,
        cursor.0.checked_add(bounds.max_x)?,
        cursor.1.checked_add(bounds.max_y)?,
    )
    .ok()?;
    canvas.viewport.screen_rect(rect)
}

/// Maps a database-unit point to layout-canvas pixels through `viewport`
/// (the inverse of the draw tools' pointer conversion).
fn layout_screen_point(viewport: Viewport, dbu: (i64, i64)) -> (f32, f32) {
    (
        dbu.0 as f32 * viewport.scale + viewport.offset_x,
        dbu.1 as f32 * viewport.scale + viewport.offset_y,
    )
}

/// One preview segment between two canvas points, drawn as its bounding
/// box (the wire-drag preview uses the same convention).
fn draw_segment(from: (f32, f32), to: (f32, f32), id: String) -> impl IntoElement {
    div()
        .id(id)
        .test_support()
        .role(Role::Group)
        .aria_label("draw preview segment")
        .absolute()
        .left(gpui_kit::px(from.0.min(to.0)))
        .top(gpui_kit::px(from.1.min(to.1)))
        .w(gpui_kit::px(
            (to.0 - from.0).abs().max(space.hairline * 2.0),
        ))
        .h(gpui_kit::px(
            (to.1 - from.1).abs().max(space.hairline * 2.0),
        ))
        .bg(ink(palette.accent))
}

/// One dash of an XL flight line, drawn as its bounding box like the other
/// canvas segments ([`draw_segment`]): horizontal and vertical dashes are
/// exact, a diagonal dash is its short bounding rectangle.
fn flight_dash(
    from: LayoutPoint,
    to: LayoutPoint,
    line_index: usize,
    dash_index: usize,
    net: &str,
    color: u32,
) -> impl IntoElement {
    div()
        .id(format!("flight-line-{line_index}-{dash_index}"))
        .test_support()
        .role(Role::Group)
        .aria_label(format!("flight line {net}"))
        .absolute()
        .left(gpui_kit::px(from.x.min(to.x)))
        .top(gpui_kit::px(from.y.min(to.y)))
        .w(gpui_kit::px((to.x - from.x).abs().max(FLIGHT_LINE_WIDTH)))
        .h(gpui_kit::px((to.y - from.y).abs().max(FLIGHT_LINE_WIDTH)))
        .bg(ink(color))
}

/// Library name of the open layout, when an editable session holds it.
fn canvas_layout_name(canvas: &LayoutCanvas) -> Option<&str> {
    canvas
        .session
        .as_ref()
        .map(|session| session.layout.name.as_str())
}

/// One DRC marker rectangle painted over the layout shapes in a distinct
/// style; the selected marker gets a stronger fill and border.
fn drc_marker_overlay(
    index: usize,
    rect: CanvasRect,
    selected: bool,
    label: &str,
) -> impl IntoElement {
    div()
        .id(format!("drc-marker-overlay-{index}"))
        .test_support()
        .role(Role::ListItem)
        .aria_label(label.to_string())
        .aria_selected(selected)
        .absolute()
        .left(gpui_kit::px(rect.x))
        .top(gpui_kit::px(rect.y))
        .w(gpui_kit::px(rect.width.max(space.hairline)))
        .h(gpui_kit::px(rect.height.max(space.hairline)))
        .border(gpui_kit::px(space.hairline * metrics.stroke_strong))
        .border_color(ink(if selected {
            palette.warning
        } else {
            palette.marker
        }))
        .bg(wash(
            palette.marker,
            if selected {
                ds::alpha::WASH
            } else {
                ds::alpha::LIGHT
            },
        ))
}

/// One absolutely positioned shape box, coloured by layer/datatype and
/// highlighted when selected or cross-probed.
fn layout_shape(
    shape: &ShapeRef,
    index: usize,
    selected: bool,
    cross_probed: bool,
    highlights: &HighlightGroups,
    display_resources: Option<&DisplayResources>,
) -> impl IntoElement {
    let bbox = shape.bbox();
    let group = shape_group(highlights, shape);
    let dimmed = !highlights.is_empty() && group.is_none();
    // Display-file colour for a matching pair, else the token cycle; a
    // highlight group still overrides both.
    let color = group
        .map(|group| highlights.color(group))
        .unwrap_or_else(|| {
            layer_color_with_display(display_resources, shape.layer(), shape.datatype())
        });

    let fill = match shape.geometry() {
        SceneGeometry::Rect(_) => wash(color, ds::alpha::WASH),
        _ => wash(color, ds::alpha::LIGHT),
    };
    let label = if cross_probed {
        format!("{} \u{b7} cross-probe", shape.describe())
    } else {
        shape.describe()
    };
    let mut element = div()
        .id(format!("layout-shape-{index}"))
        .test_support()
        .role(Role::ListItem)
        .aria_label(label)
        .aria_selected(selected)
        .tab_index(0)
        .absolute()
        .left(gpui_kit::px(bbox.x))
        .top(gpui_kit::px(bbox.y))
        .w(gpui_kit::px(bbox.width.max(space.hairline)))
        .h(gpui_kit::px(bbox.height.max(space.hairline)))
        .cursor_pointer()
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(if selected {
            palette.selection_border
        } else {
            color
        }))
        .bg(fill);
    if cross_probed && !selected {
        // Visible cross-probe highlight: amber border over an amber wash.
        element = element
            .border(gpui_kit::px(space.hairline * metrics.stroke_strong))
            .border_color(ink(palette.probe))
            .bg(wash(palette.probe, ds::alpha::TINT));
    }
    if let Some(group) = group {
        element = element.aria_description(format!("highlight group {group}"));
    } else if dimmed {
        element = element.aria_description("dimmed").opacity(ds::opacity::DIM);
    }
    element
}

/// One colour per visible signal, cycled deterministically.
fn waveform_color(index: usize) -> u32 {
    ds::WAVEFORM_COLORS[index % ds::WAVEFORM_COLORS.len()]
}

/// Symbol editor canvas: clickable pin stubs and shapes painted from the pure
/// [`SymbolScene`].
fn symbol_canvas(canvas: &SymbolCanvas, cx: &mut Context<Workbench>) -> impl IntoElement {
    let mut area = div()
        .id("symbol-canvas")
        .test_support()
        .role(Role::Group)
        .aria_label("Symbol canvas")
        .relative()
        .w(gpui_kit::px(metrics.canvas_width))
        .h(gpui_kit::px(metrics.canvas_height))
        .bg(ink(palette.canvas))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .overflow_hidden();

    // Shapes first, pins on top: the same order hit testing resolves.
    for shape in canvas.scene.shapes() {
        let selected = canvas.is_selected(SymbolElement::Shape(shape.index()));
        area = area.child(symbol_shape_element(shape, selected, cx));
    }
    for pin in canvas.scene.pins() {
        let selected = canvas.is_selected(SymbolElement::Pin(pin.index()));
        area = area.child(symbol_pin_element(pin, selected, cx));
    }
    area
}

/// One clickable pin: a stub from anchor to body end, its direction glyph,
/// the shape decoration, and the pin label.
fn symbol_pin_element(
    pin: &SymbolScenePin,
    selected: bool,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let index = pin.index();
    let hit = pin.hit_rect();
    let anchor = pin.anchor();
    let endpoint = pin.endpoint();
    let stub_left = anchor.x.min(endpoint.x) - hit.x;
    let stub_top = anchor.y - hit.y;
    let stub_width = (endpoint.x - anchor.x).abs().max(space.hairline);
    let glyph_left = pin.glyph_position().x - hit.x;
    let glyph_top = pin.glyph_position().y - hit.y;
    let decoration_left = pin.decoration_position().x - hit.x;
    let decoration_top = pin.decoration_position().y - hit.y;
    let label_left = pin.label_position().x - hit.x;
    let label_top = pin.label_position().y - hit.y;
    let stroke = if selected {
        palette.selection_border
    } else {
        palette.pin
    };

    let mut element = div()
        .id(format!("symbol-pin-{index}"))
        .test_support()
        .role(Role::Button)
        .aria_label(format!(
            "pin {} {} {}",
            pin.name(),
            pin.direction().text(),
            pin.shape().text()
        ))
        .aria_selected(selected)
        .tab_index(0)
        .cursor_pointer()
        .absolute()
        .left(gpui_kit::px(hit.x))
        .top(gpui_kit::px(hit.y))
        .w(gpui_kit::px(hit.width.max(space.hairline)))
        .h(gpui_kit::px(hit.height.max(space.hairline)))
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  event: &ClickEvent,
                  window: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.focus_shell(window, cx);
                let add = event.modifiers().shift;
                if let Some(canvas) = this.symbol.as_mut() {
                    canvas.select(SymbolElement::Pin(index), add);
                }
                cx.notify();
            },
        ))
        .child(
            div()
                .absolute()
                .left(gpui_kit::px(stub_left))
                .top(gpui_kit::px(stub_top))
                .w(gpui_kit::px(stub_width))
                .h(gpui_kit::px(space.hairline))
                .bg(ink(stroke)),
        )
        .child(
            Label::new(pin.glyph())
                .id(format!("symbol-pin-glyph-{index}"))
                .absolute()
                .left(gpui_kit::px(glyph_left))
                .top(gpui_kit::px(glyph_top))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
        )
        .child(
            Label::new(pin.label().to_string())
                .id(format!("symbol-pin-label-{index}"))
                .absolute()
                .left(gpui_kit::px(label_left))
                .top(gpui_kit::px(label_top))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.text)),
        );
    if !pin.decoration().is_empty() {
        element = element.child(
            Label::new(pin.decoration())
                .id(format!("symbol-pin-decoration-{index}"))
                .absolute()
                .left(gpui_kit::px(decoration_left))
                .top(gpui_kit::px(decoration_top))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
        );
    }
    if selected {
        element = element
            .border(gpui_kit::px(space.hairline))
            .border_color(ink(palette.selection_border))
            .bg(wash(palette.accent, ds::alpha::FAINT));
    }
    element
}

/// One clickable graphic shape.
fn symbol_shape_element(
    shape: &SymbolSceneShape,
    selected: bool,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let index = shape.index();
    let bounds = shape.bounds();
    let mut element = div()
        .id(format!("symbol-shape-{index}"))
        .test_support()
        .role(Role::Button)
        .aria_label(shape.description().to_string())
        .aria_selected(selected)
        .tab_index(0)
        .cursor_pointer()
        .absolute()
        .left(gpui_kit::px(bounds.x))
        .top(gpui_kit::px(bounds.y))
        .w(gpui_kit::px(bounds.width.max(space.hairline)))
        .h(gpui_kit::px(bounds.height.max(space.hairline)))
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  event: &ClickEvent,
                  window: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.focus_shell(window, cx);
                let add = event.modifiers().shift;
                if let Some(canvas) = this.symbol.as_mut() {
                    canvas.select(SymbolElement::Shape(index), add);
                }
                cx.notify();
            },
        ));
    let stroke = if selected {
        palette.selection_border
    } else {
        palette.border_strong
    };
    element = match shape.kind() {
        SceneShapeKind::Line { a, b } => {
            if a.y == b.y || a.x == b.x {
                element.bg(ink(if selected { stroke } else { palette.wire }))
            } else {
                element
                    .border(gpui_kit::px(space.hairline))
                    .border_color(ink(stroke))
                    .bg(wash(palette.wire, ds::alpha::FAINT))
            }
        }
        SceneShapeKind::Rect { filled, .. } => element
            .border(gpui_kit::px(space.hairline))
            .border_color(ink(stroke))
            .bg(wash(
                palette.accent,
                if *filled {
                    ds::alpha::WASH
                } else {
                    ds::alpha::FAINT
                },
            )),
        SceneShapeKind::Circle { .. } => element
            .rounded(gpui_kit::px(radii.full))
            .border(gpui_kit::px(space.hairline))
            .border_color(ink(stroke))
            .bg(wash(palette.accent, ds::alpha::FAINT)),
        SceneShapeKind::Text { text, .. } => element.child(
            Label::new(text.clone())
                .id(format!("symbol-shape-text-{index}"))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(stroke)),
        ),
    };
    if selected {
        element = element
            .border(gpui_kit::px(space.hairline * metrics.stroke_strong))
            .border_color(ink(palette.selection_border));
    }
    element
}

/// Waveform panel: the plotted signals, cursor strip, and cursor controls.
///
/// The signal list lives in the sidebar's Signals tab, so the plot keeps the
/// full canvas width. The plot is the first child so its window origin stays
/// `canvas origin + panel padding`, which is what the pointer handler assumes;
/// the CSV/PNG export row and the VCD import/export controls therefore sit
/// below the plot, after the cursor controls, never above it.
/// Borrowed panels the centre waveform panel renders.
struct WaveformPanels<'a> {
    view: &'a WaveformView,
    vcd_path: Option<&'a Entity<InputState>>,
    vcd_error: Option<&'a str>,
    vcd_export_path: Option<&'a Entity<InputState>>,
    vcd_export_threshold: Option<&'a Entity<InputState>>,
    vcd_export_error: Option<&'a str>,
    vcd_export_confirmation: Option<&'a str>,
    csv_export_path: Option<&'a Entity<InputState>>,
    png_export_path: Option<&'a Entity<InputState>>,
    csv_export_error: Option<&'a str>,
    csv_export_confirmation: Option<&'a str>,
    png_export_error: Option<&'a str>,
    png_export_confirmation: Option<&'a str>,
    project_open: bool,
}

fn waveform_panel(panels: WaveformPanels<'_>, cx: &mut Context<Workbench>) -> impl IntoElement {
    let WaveformPanels {
        view,
        vcd_path,
        vcd_error,
        vcd_export_path,
        vcd_export_threshold,
        vcd_export_error,
        vcd_export_confirmation,
        csv_export_path,
        png_export_path,
        csv_export_error,
        csv_export_confirmation,
        png_export_error,
        png_export_confirmation,
        project_open,
    } = panels;
    div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.md))
        .p(gpui_kit::px(space.lg))
        .child(waveform_plot(view, cx))
        .child(waveform_cursor_strip(view))
        .child(waveform_controls(view, cx))
        .child(waveform_csv_png_export_controls(
            csv_export_path,
            png_export_path,
            csv_export_error,
            csv_export_confirmation,
            png_export_error,
            png_export_confirmation,
            cx,
        ))
        .child(vcd_import_controls(
            vcd_path,
            vcd_error,
            project_open,
            VcdImportSource::WaveformPanel,
            cx,
        ))
        .child(vcd_export_controls(
            vcd_export_path,
            vcd_export_threshold,
            vcd_export_error,
            vcd_export_confirmation,
            true,
            VcdExportSource::WaveformPanel,
            cx,
        ))
}

/// Cursor X values, their distance, and the placement mode under the plot.
/// In eye, histogram, and Smith modes the cursors are hidden, so the strip
/// says so instead of showing X values that cannot be moved until the mode
/// is left (histogram mode, which takes plot precedence over both, is named
/// first when several are on; Smith over eye).
fn waveform_cursor_strip(view: &WaveformView) -> impl IntoElement {
    if view.in_histogram_mode() {
        return div()
            .id("waveform-cursor-strip")
            .test_support()
            .flex()
            .flex_row()
            .items_center()
            .gap(gpui_kit::px(space.md))
            .child(
                Label::new("Histogram: cursors hidden")
                    .id("waveform-cursor-histogram-label")
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.muted)),
            );
    }
    if view.in_smith_mode() {
        return div()
            .id("waveform-cursor-strip")
            .test_support()
            .flex()
            .flex_row()
            .items_center()
            .gap(gpui_kit::px(space.md))
            .child(
                Label::new("Smith: cursors hidden")
                    .id("waveform-cursor-smith-label")
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.muted)),
            );
    }
    if view.in_eye_mode() {
        return div()
            .id("waveform-cursor-strip")
            .test_support()
            .flex()
            .flex_row()
            .items_center()
            .gap(gpui_kit::px(space.md))
            .child(
                Label::new("Eye: cursors hidden")
                    .id("waveform-cursor-eye-label")
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.muted)),
            );
    }
    let pair = view.cursors();
    let label = |id: &'static str, text: String, color: u32| {
        Label::new(text)
            .id(id)
            .text_size(gpui_kit::px(type_.caption))
            .text_color(ink(color))
    };
    div()
        .id("waveform-cursor-strip")
        .test_support()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(gpui_kit::px(space.md))
        .child(label(
            "waveform-cursor-a-x",
            format!("A {}", metric(pair.a())),
            palette.warning,
        ))
        .child(label(
            "waveform-cursor-b-x",
            format!("B {}", metric(pair.b())),
            palette.success,
        ))
        .child(label(
            "waveform-cursor-delta",
            format!("\u{0394} {}", metric(pair.delta())),
            palette.muted,
        ))
        .child(label(
            "waveform-cursor-mode",
            format!(
                "{} \u{00b7} {} \u{00b7} active {}",
                if pair.shared() {
                    "shared X"
                } else {
                    "independent X"
                },
                pair.snap().label(),
                pair.active().label()
            ),
            palette.muted,
        ))
}

/// One small toggle chip with `aria-selected`, used by the cursor controls.
fn waveform_chip(
    id: String,
    text: String,
    selected: bool,
    cx: &mut Context<Workbench>,
    handler: impl Fn(&mut Workbench) + 'static,
) -> impl IntoElement {
    div()
        .id(id.clone())
        .test_support()
        .role(Role::Button)
        .aria_label(text.clone())
        .aria_selected(selected)
        .tab_index(0)
        .cursor_pointer()
        .h(gpui_kit::px(metrics.row_height_compact))
        .px(gpui_kit::px(space.sm))
        .rounded(gpui_kit::px(radii.sm))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(if selected {
            palette.accent
        } else {
            palette.border_strong
        }))
        .bg(ink(if selected {
            palette.accent_soft
        } else {
            palette.panel_raised
        }))
        .text_size(gpui_kit::px(type_.caption))
        .text_color(ink(if selected {
            palette.accent
        } else {
            palette.text
        }))
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            handler(this);
            this.focus_shell(window, cx);
            cx.notify();
        }))
        .child(Label::new(text).id(format!("{id}-text")))
}

/// Cursor mode toggles: active cursor, shared/independent X, snap/free, plus
/// the plot layout (overlay/strips) and vertical scale (linear/dB) modes and
/// the eye-diagram, histogram, and Smith-chart toggles.
///
/// In eye, histogram, and Smith modes the cursor chips are inert (the
/// cursors are hidden until the mode is left, with their positions
/// preserved); the layout/scale chips still select the mode the plot
/// returns to when the overlay mode is toggled off.
fn waveform_controls(view: &WaveformView, cx: &mut Context<Workbench>) -> impl IntoElement {
    let pair = view.cursors();
    let active = pair.active();
    let shared = pair.shared();
    let snap = pair.snap();
    let layout = view.layout_mode();
    let scale = view.scale_mode();
    let eye = view.in_eye_mode();
    let histogram_mode = view.in_histogram_mode();
    let smith_mode = view.in_smith_mode();
    div()
        .id("waveform-cursor-controls")
        .test_support()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(gpui_kit::px(space.xs))
        .child(waveform_chip(
            "waveform-cursor-active-a".to_string(),
            "A".to_string(),
            active == CursorId::A,
            cx,
            |workbench| {
                if let Some(view) = workbench.waveform.as_mut()
                    && !view.cursors_hidden()
                {
                    view.set_active_cursor(CursorId::A);
                }
            },
        ))
        .child(waveform_chip(
            "waveform-cursor-active-b".to_string(),
            "B".to_string(),
            active == CursorId::B,
            cx,
            |workbench| {
                if let Some(view) = workbench.waveform.as_mut()
                    && !view.cursors_hidden()
                {
                    view.set_active_cursor(CursorId::B);
                }
            },
        ))
        .child(waveform_chip(
            "waveform-cursor-link".to_string(),
            if shared {
                "linked X".to_string()
            } else {
                "independent X".to_string()
            },
            shared,
            cx,
            |workbench| {
                if let Some(view) = workbench.waveform.as_mut()
                    && !view.cursors_hidden()
                {
                    view.toggle_cursor_shared();
                }
            },
        ))
        .child(waveform_chip(
            "waveform-cursor-snap".to_string(),
            format!("snap: {}", snap.label()),
            snap == CursorSnap::Sample,
            cx,
            |workbench| {
                if let Some(view) = workbench.waveform.as_mut()
                    && !view.cursors_hidden()
                {
                    view.toggle_cursor_snap();
                }
            },
        ))
        .child(waveform_chip(
            "waveform-layout-overlay".to_string(),
            LayoutMode::Overlay.label().to_string(),
            layout == LayoutMode::Overlay,
            cx,
            |workbench| {
                if let Some(view) = workbench.waveform.as_mut() {
                    view.set_layout_mode(LayoutMode::Overlay);
                }
            },
        ))
        .child(waveform_chip(
            "waveform-layout-strips".to_string(),
            LayoutMode::Strips.label().to_string(),
            layout == LayoutMode::Strips,
            cx,
            |workbench| {
                if let Some(view) = workbench.waveform.as_mut() {
                    view.set_layout_mode(LayoutMode::Strips);
                }
            },
        ))
        .child(waveform_chip(
            "waveform-scale-linear".to_string(),
            ScaleMode::Linear.label().to_string(),
            scale == ScaleMode::Linear,
            cx,
            |workbench| {
                if let Some(view) = workbench.waveform.as_mut() {
                    view.set_scale_mode(ScaleMode::Linear);
                }
            },
        ))
        .child(waveform_chip(
            "waveform-scale-db".to_string(),
            ScaleMode::LogDb.label().to_string(),
            scale == ScaleMode::LogDb,
            cx,
            |workbench| {
                if let Some(view) = workbench.waveform.as_mut() {
                    view.set_scale_mode(ScaleMode::LogDb);
                }
            },
        ))
        .child(waveform_chip(
            "waveform-eye".to_string(),
            "Eye".to_string(),
            eye,
            cx,
            |workbench| {
                workbench.toggle_waveform_eye();
            },
        ))
        .child(waveform_chip(
            "waveform-histogram".to_string(),
            "Histogram".to_string(),
            histogram_mode,
            cx,
            |workbench| {
                workbench.toggle_waveform_histogram();
            },
        ))
        .child(waveform_chip(
            "waveform-smith".to_string(),
            "Smith".to_string(),
            smith_mode,
            cx,
            |workbench| {
                workbench.toggle_waveform_smith();
            },
        ))
}

/// Axes, legend, one staircase polyline per visible signal, and the A/B
/// cursors.
///
/// Every pair of consecutive samples becomes a 1.5px vertical span plus a 1px
/// horizontal join, so a diagonal polyline is drawn as connected div segments
/// (this gpui-kit version has no rotated div transform). Clicking or dragging
/// moves the nearest cursor; Alt temporarily frees snapping.
///
/// In eye mode the overlay/strips traces, strip decorations, and cursors are
/// replaced by the folded per-period eye series of the eye target signal
/// (see [`WaveformView::eye_series`]): one staircase polyline per period in
/// the target's signal colour at 40% alpha ([`ds::alpha::WASH`]), so
/// overlapping periods accumulate into the eye density. The eye is
/// linear-only and full-height regardless of the scale/layout modes, which
/// apply again unchanged when eye mode is left.
///
/// In histogram mode the traces, strip decorations, eye series, and cursors
/// are instead replaced by one bar per bin of the histogram target signal
/// (see [`WaveformView::active_histogram`]), sized by bin count against the
/// tallest bin, with min/max value labels on the value axis and a
/// max-count label on the count axis. Histogram mode takes precedence over
/// an active eye diagram; toggling it off restores the scale/layout/eye
/// rendering exactly. Cursors are hidden and inert in both overlay modes
/// (documented on [`WaveformView::cursors_hidden`]); measurements still
/// compute on the raw samples either way.
///
/// In Smith mode the traces, strip decorations, eye series, histogram bars,
/// and cursors are instead replaced by the Smith chart of the fixed pair
/// (see [`WaveformView::active_smith_points`]): the unit circle and grid
/// polylines of [`smith_grid`] in muted/border tokens, centered in the
/// plot rectangle with the diameter the smaller plot dimension allows
/// (`x = Re Γ` right, `y = Im Γ` up), and the pair's points as markers
/// joined by a connected polyline in sample (frequency) order in the
/// pair's signal colour. Smith mode takes precedence over an active eye
/// diagram but not over histogram mode; toggling it off restores the
/// previous rendering exactly, with cursors hidden and inert while it is
/// on, exactly as in the other overlay modes.
fn waveform_plot(view: &WaveformView, cx: &mut Context<Workbench>) -> impl IntoElement {
    let width = metrics.waveform_width;
    let height = metrics.waveform_height;
    let eye = view.in_eye_mode();
    let histogram_mode = view.in_histogram_mode();
    let smith_mode = view.in_smith_mode();
    let active_histogram = if histogram_mode {
        view.active_histogram()
    } else {
        None
    };
    let histogram_name = active_histogram
        .as_ref()
        .map(|(name, _histogram)| name.clone());
    let active_smith = if smith_mode && !histogram_mode {
        view.active_smith_points()
    } else {
        None
    };
    let smith_name = active_smith.as_ref().map(|(name, _points)| name.clone());
    let eye_name = view.eye_signal().map(str::to_string);
    let eye_cycles = if eye && !histogram_mode && active_smith.is_none() {
        eye_name
            .as_deref()
            .and_then(|name| view.eye_series(name).ok())
    } else {
        None
    };
    let plotted = if eye || histogram_mode || smith_mode {
        BTreeMap::new()
    } else {
        view.plot_rect(width, height)
    };
    let mut plot = div()
        .id("waveform-plot")
        .test_support()
        .role(Role::Group)
        .aria_label("Waveform plot")
        .relative()
        .w(gpui_kit::px(width))
        .h(gpui_kit::px(height))
        .bg(ink(palette.canvas))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(
                |this: &mut Workbench,
                 event: &MouseDownEvent,
                 window: &mut Window,
                 cx: &mut Context<Workbench>| {
                    this.focus_shell(window, cx);
                    this.begin_waveform_drag(event.position, event.modifiers);
                    cx.notify();
                },
            ),
        )
        .on_mouse_move(cx.listener(
            |this: &mut Workbench,
             event: &MouseMoveEvent,
             _: &mut Window,
             cx: &mut Context<Workbench>| {
                if this.waveform_drag.is_none() {
                    return;
                }
                this.drag_waveform_cursor(event.position, event.modifiers);
                cx.notify();
            },
        ))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(
                |this: &mut Workbench,
                 _: &MouseUpEvent,
                 _: &mut Window,
                 cx: &mut Context<Workbench>| {
                    if this.waveform_drag.take().is_some() {
                        cx.notify();
                    }
                },
            ),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(
                |this: &mut Workbench,
                 _: &MouseUpEvent,
                 _: &mut Window,
                 cx: &mut Context<Workbench>| {
                    if this.waveform_drag.take().is_some() {
                        cx.notify();
                    }
                },
            ),
        );

    plot = plot
        .child(
            div()
                .id("waveform-axis-x")
                .test_support()
                .absolute()
                .left(gpui_kit::px(PLOT_PADDING))
                .top(gpui_kit::px(height - PLOT_PADDING))
                .w(gpui_kit::px(width - 2.0 * PLOT_PADDING))
                .h(gpui_kit::px(space.hairline))
                .bg(ink(palette.border_strong)),
        )
        .child(
            div()
                .id("waveform-axis-y")
                .test_support()
                .absolute()
                .left(gpui_kit::px(PLOT_PADDING))
                .top(gpui_kit::px(PLOT_PADDING))
                .w(gpui_kit::px(space.hairline))
                .h(gpui_kit::px(height - 2.0 * PLOT_PADDING))
                .bg(ink(palette.border_strong)),
        );

    // Legend: one entry per visible signal; hidden signals leave no entry.
    // In eye mode only the eye target is legended, in histogram mode only
    // the histogram target, and in Smith mode only the Smith pair base
    // (each is the only painted series; a Smith base takes its `<base>.re`
    // partner's colour below).
    let legend_names: Vec<&str> = if histogram_mode {
        histogram_name.as_deref().into_iter().collect()
    } else if let Some(name) = smith_name.as_deref() {
        vec![name]
    } else if eye {
        eye_name.as_deref().into_iter().collect()
    } else {
        view.visible()
    };
    for (index, name) in legend_names.iter().enumerate() {
        let smith_re_name = format!("{name}.re");
        let color_index = view
            .visible()
            .iter()
            .position(|candidate| candidate == name)
            .or_else(|| {
                view.signals()
                    .iter()
                    .position(|candidate| candidate == name)
            })
            .or_else(|| {
                view.signals()
                    .iter()
                    .position(|candidate| *candidate == smith_re_name.as_str())
            })
            .unwrap_or(0);
        plot = plot.child(
            div()
                .absolute()
                .left(gpui_kit::px(PLOT_PADDING + space.sm))
                .top(gpui_kit::px(
                    PLOT_PADDING + space.sm + index as f32 * space.xl,
                ))
                .flex()
                .flex_row()
                .items_center()
                .gap(gpui_kit::px(space.xs))
                .child(
                    div()
                        .w(gpui_kit::px(space.md))
                        .h(gpui_kit::px(space.hairline * metrics.stroke_strong))
                        .bg(ink(waveform_color(color_index))),
                )
                .child(
                    Label::new(*name)
                        .id(format!("waveform-legend-{name}"))
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(palette.muted)),
                ),
        );
    }

    for (signal_index, (name, points)) in plotted.iter().enumerate() {
        let color = waveform_color(signal_index);
        if let [point] = points.as_slice() {
            plot = plot.child(waveform_dot(name, *point, color));
        }
        for (index, pair) in points.windows(2).enumerate() {
            let (a, b) = (pair[0], pair[1]);
            plot = plot
                .child(
                    div()
                        .id(format!("waveform-segment-{name}-{index}"))
                        .test_support()
                        .absolute()
                        .left(gpui_kit::px(a.x))
                        .top(gpui_kit::px(a.y.min(b.y)))
                        .w(gpui_kit::px(space.half + space.hairline / 2.0))
                        .h(gpui_kit::px((b.y - a.y).abs().max(space.hairline)))
                        .bg(ink(color)),
                )
                .child(
                    div()
                        .id(format!("waveform-join-{name}-{index}"))
                        .test_support()
                        .absolute()
                        .left(gpui_kit::px(a.x.min(b.x)))
                        .top(gpui_kit::px(b.y))
                        .w(gpui_kit::px((b.x - a.x).abs().max(space.hairline)))
                        .h(gpui_kit::px(space.hairline))
                        .bg(ink(color)),
                );
        }
    }

    // Eye mode: one staircase polyline per folded period of the eye target,
    // in its signal colour at 40% alpha so overlapping periods accumulate
    // into the eye density. Segments never join across periods because each
    // period is its own series (see `WaveformView::eye_series`).
    if let (Some(name), Some(cycles)) = (eye_name.as_ref(), eye_cycles.as_ref()) {
        let color_index = view
            .visible()
            .iter()
            .position(|candidate| candidate == &name.as_str())
            .or_else(|| {
                view.signals()
                    .iter()
                    .position(|candidate| *candidate == name.as_str())
            })
            .unwrap_or(0);
        let color = waveform_color(color_index);
        let inner_width = (width - 2.0 * PLOT_PADDING).max(0.0);
        let inner_height = (height - 2.0 * PLOT_PADDING).max(0.0);
        let screen = |phase: f64, normalized: f64| WaveformPoint {
            x: PLOT_PADDING + phase as f32 * inner_width,
            y: PLOT_PADDING + (1.0 - normalized as f32) * inner_height,
        };
        for (cycle, points) in cycles.iter().enumerate() {
            if let [point] = points.as_slice() {
                let point = screen(point.0, point.1);
                plot = plot.child(
                    div()
                        .id(format!("waveform-eye-dot-{name}-{cycle}"))
                        .test_support()
                        .absolute()
                        .left(gpui_kit::px(point.x - space.hairline))
                        .top(gpui_kit::px(point.y - space.hairline))
                        .w(gpui_kit::px(space.half))
                        .h(gpui_kit::px(space.half))
                        .rounded(gpui_kit::px(radii.full))
                        .bg(wash(color, ds::alpha::WASH)),
                );
            }
            for (index, pair) in points.windows(2).enumerate() {
                let a = screen(pair[0].0, pair[0].1);
                let b = screen(pair[1].0, pair[1].1);
                plot = plot
                    .child(
                        div()
                            .id(format!("waveform-eye-segment-{name}-{cycle}-{index}"))
                            .test_support()
                            .absolute()
                            .left(gpui_kit::px(a.x))
                            .top(gpui_kit::px(a.y.min(b.y)))
                            .w(gpui_kit::px(space.half + space.hairline / 2.0))
                            .h(gpui_kit::px((b.y - a.y).abs().max(space.hairline)))
                            .bg(wash(color, ds::alpha::WASH)),
                    )
                    .child(
                        div()
                            .id(format!("waveform-eye-join-{name}-{cycle}-{index}"))
                            .test_support()
                            .absolute()
                            .left(gpui_kit::px(a.x.min(b.x)))
                            .top(gpui_kit::px(b.y))
                            .w(gpui_kit::px((b.x - a.x).abs().max(space.hairline)))
                            .h(gpui_kit::px(space.hairline))
                            .bg(wash(color, ds::alpha::WASH)),
                    );
            }
        }
    }

    // Histogram mode: one rect bar per bin of the histogram target, laid
    // out left-to-right over the value range and rising from the bottom
    // axis to a height proportional to its count against the tallest bin,
    // in the target's signal colour. The value axis carries min/max labels
    // at its ends and the count axis the maximum count at its top.
    if let Some((name, hist)) = &active_histogram {
        let color_index = view
            .visible()
            .iter()
            .position(|candidate| candidate == &name.as_str())
            .or_else(|| {
                view.signals()
                    .iter()
                    .position(|candidate| *candidate == name.as_str())
            })
            .unwrap_or(0);
        let color = waveform_color(color_index);
        let inner_width = (width - 2.0 * PLOT_PADDING).max(0.0);
        let inner_height = (height - 2.0 * PLOT_PADDING).max(0.0);
        let max_count = hist.counts.iter().max().copied().unwrap_or(0);
        let bin_count = hist.counts.len();
        if bin_count > 0 && max_count > 0 {
            let slot = inner_width / bin_count as f32;
            let bar_width = (slot - 1.0).max(space.hairline);
            for (index, count) in hist.counts.iter().enumerate() {
                let bar_height = *count as f32 / max_count as f32 * inner_height;
                plot = plot.child(
                    div()
                        .id(format!("waveform-histogram-bar-{name}-{index}"))
                        .test_support()
                        .absolute()
                        .left(gpui_kit::px(PLOT_PADDING + index as f32 * slot))
                        .top(gpui_kit::px(PLOT_PADDING + inner_height - bar_height))
                        .w(gpui_kit::px(bar_width))
                        .h(gpui_kit::px(bar_height))
                        .bg(ink(color)),
                );
            }
        }
        let unit = view
            .signal(name)
            .map(|signal| signal.unit.as_str())
            .unwrap_or("");
        let label_left = (width - PLOT_PADDING - space.xl * 9.0).max(PLOT_PADDING);
        let axis_top = (height - PLOT_PADDING - type_.caption).max(PLOT_PADDING);
        plot = plot
            .child(
                Label::new(waveform_histogram_axis_label(name, "min", hist.min, unit))
                    .id(format!("waveform-histogram-min-{name}"))
                    .absolute()
                    .left(gpui_kit::px(PLOT_PADDING))
                    .top(gpui_kit::px(axis_top))
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.muted)),
            )
            .child(
                Label::new(waveform_histogram_axis_label(name, "max", hist.max, unit))
                    .id(format!("waveform-histogram-max-{name}"))
                    .absolute()
                    .left(gpui_kit::px(label_left))
                    .top(gpui_kit::px(axis_top))
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.muted)),
            )
            .child(
                Label::new(format!("{name} max count {max_count}"))
                    .id(format!("waveform-histogram-count-max-{name}"))
                    .absolute()
                    .left(gpui_kit::px(label_left))
                    .top(gpui_kit::px(PLOT_PADDING))
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.muted)),
            );
    }

    // Smith mode: the unit circle and grid polylines centered in the plot
    // rectangle (diameter = the smaller inner dimension, `x = Re Γ` to
    // the right, `y = Im Γ` up), then the fixed pair's points as markers
    // joined in sample (frequency) order. Every polyline paints as the
    // same staircase segment divs as the traces, so a diagonal joins
    // without a rotated transform; grid lines take the border/muted
    // tokens and the trace the `.re` partner's signal colour.
    if let Some((name, smith_data)) = &active_smith {
        let re_name = format!("{name}.re");
        let color_index = view
            .visible()
            .iter()
            .position(|candidate| *candidate == re_name.as_str())
            .or_else(|| {
                view.signals()
                    .iter()
                    .position(|candidate| *candidate == re_name.as_str())
            })
            .unwrap_or(0);
        let color = waveform_color(color_index);
        let inner_width = (width - 2.0 * PLOT_PADDING).max(0.0);
        let inner_height = (height - 2.0 * PLOT_PADDING).max(0.0);
        let radius_px = inner_width.min(inner_height) / 2.0;
        let center_x = PLOT_PADDING + inner_width / 2.0;
        let center_y = PLOT_PADDING + inner_height / 2.0;
        let map = |point: (f64, f64)| WaveformPoint {
            x: center_x + point.0 as f32 * radius_px,
            y: center_y - point.1 as f32 * radius_px,
        };
        let grid = smith_grid();
        let trace: Vec<WaveformPoint> = smith_data.points.iter().map(|point| map(*point)).collect();
        let mut polylines: Vec<(String, Vec<WaveformPoint>, u32)> = vec![
            (
                "waveform-smith-unit".to_string(),
                grid.unit_circle.iter().map(|point| map(*point)).collect(),
                palette.border_strong,
            ),
            (
                format!("waveform-smith-segment-{name}"),
                trace.clone(),
                color,
            ),
        ];
        for (circle_index, circle) in grid.circles.iter().enumerate() {
            polylines.push((
                format!("waveform-smith-circle-{circle_index}"),
                circle.points.iter().map(|point| map(*point)).collect(),
                palette.muted,
            ));
        }
        for (arc_index, arc) in grid.arcs.iter().enumerate() {
            polylines.push((
                format!("waveform-smith-arc-{arc_index}"),
                arc.points.iter().map(|point| map(*point)).collect(),
                palette.muted,
            ));
        }
        for (prefix, points, line_color) in &polylines {
            for (index, pair) in points.windows(2).enumerate() {
                let (a, b) = (pair[0], pair[1]);
                plot = plot
                    .child(
                        div()
                            .id(format!("{prefix}-{index}"))
                            .test_support()
                            .absolute()
                            .left(gpui_kit::px(a.x))
                            .top(gpui_kit::px(a.y.min(b.y)))
                            .w(gpui_kit::px(space.half + space.hairline / 2.0))
                            .h(gpui_kit::px((b.y - a.y).abs().max(space.hairline)))
                            .bg(ink(*line_color)),
                    )
                    .child(
                        div()
                            .id(format!("{prefix}-join-{index}"))
                            .test_support()
                            .absolute()
                            .left(gpui_kit::px(a.x.min(b.x)))
                            .top(gpui_kit::px(b.y))
                            .w(gpui_kit::px((b.x - a.x).abs().max(space.hairline)))
                            .h(gpui_kit::px(space.hairline))
                            .bg(ink(*line_color)),
                    );
            }
        }
        for (index, point) in trace.iter().enumerate() {
            plot = plot.child(
                div()
                    .id(format!("waveform-smith-marker-{name}-{index}"))
                    .test_support()
                    .absolute()
                    .left(gpui_kit::px(point.x - space.hairline))
                    .top(gpui_kit::px(point.y - space.hairline))
                    .w(gpui_kit::px(space.half))
                    .h(gpui_kit::px(space.half))
                    .rounded(gpui_kit::px(radii.full))
                    .bg(ink(color)),
            );
        }
    }

    // Strips mode: a separator in each padding gap between bands and the
    // band's min/max axis labels at its right edge, above the traces.
    // `strip_ranges` is empty in overlay mode, so this paints nothing there.
    // The band coordinates are normalized mathematical ones (0 bottom), the
    // same space `plot_rect` inverts, so labels sit exactly at band edges.
    let strips = view.strip_ranges();
    if !eye && !histogram_mode && !smith_mode && !strips.is_empty() {
        let inner_height = (height - 2.0 * PLOT_PADDING).max(0.0);
        let y_pixel = |normalized_y: f64| PLOT_PADDING + (1.0 - normalized_y as f32) * inner_height;
        for (index, pair) in strips.windows(2).enumerate() {
            let separator_y = 0.5 * (pair[0].y_min + pair[1].y_max);
            plot = plot.child(
                div()
                    .id(format!("waveform-strip-separator-{index}"))
                    .test_support()
                    .absolute()
                    .left(gpui_kit::px(PLOT_PADDING))
                    .top(gpui_kit::px(y_pixel(separator_y) - space.hairline / 2.0))
                    .w(gpui_kit::px(width - 2.0 * PLOT_PADDING))
                    .h(gpui_kit::px(space.hairline))
                    .bg(ink(palette.border_strong)),
            );
        }
        let label_left = (width - PLOT_PADDING - space.xl * 9.0).max(PLOT_PADDING);
        for strip in &strips {
            let unit = view
                .signal(&strip.signal)
                .map(|signal| signal.unit.as_str())
                .unwrap_or("");
            plot = plot
                .child(
                    Label::new(waveform_strip_label(strip, view.scale_mode(), unit, true))
                        .id(format!("waveform-strip-{}-max", strip.signal))
                        .absolute()
                        .left(gpui_kit::px(label_left))
                        .top(gpui_kit::px(y_pixel(strip.y_max)))
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(palette.muted)),
                )
                .child(
                    Label::new(waveform_strip_label(strip, view.scale_mode(), unit, false))
                        .id(format!("waveform-strip-{}-min", strip.signal))
                        .absolute()
                        .left(gpui_kit::px(label_left))
                        .top(gpui_kit::px(
                            (y_pixel(strip.y_min) - type_.caption).max(PLOT_PADDING),
                        ))
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(palette.muted)),
                );
        }
    }

    // Cursors above the traces: a full-height vertical line plus its letter
    // and X value. Shared mode draws one line (A's) but keeps both labels,
    // stacked, so the link is visible. Hidden in eye, histogram, and Smith
    // modes (inert there too; see the drag/key handlers), with positions
    // preserved for the restore.
    for id in [CursorId::A, CursorId::B]
        .into_iter()
        .filter(|_| !eye && !histogram_mode && !smith_mode)
    {
        let x = view.cursor_x(id);
        let Some(px) = view.plot_x(x, width) else {
            continue;
        };
        let color = match id {
            CursorId::A => palette.warning,
            CursorId::B => palette.success,
        };
        let active = view.cursors().active() == id;
        if id == CursorId::A || !view.cursors().shared() {
            plot = plot.child(
                div()
                    .id(format!("waveform-cursor-{}", id.key()))
                    .test_support()
                    .absolute()
                    .left(gpui_kit::px(px - space.hairline / 2.0))
                    .top(gpui_kit::px(PLOT_PADDING))
                    .w(gpui_kit::px(if active {
                        space.half
                    } else {
                        space.hairline
                    }))
                    .h(gpui_kit::px(height - 2.0 * PLOT_PADDING))
                    .bg(ink(color)),
            );
        }
        plot = plot.child(
            Label::new(format!("{} {}", id.label(), metric(x)))
                .id(format!("waveform-cursor-label-{}", id.key()))
                .absolute()
                .left(gpui_kit::px((px + space.xs).min(width - 72.0)))
                .top(gpui_kit::px(
                    PLOT_PADDING
                        + if id == CursorId::A {
                            space.zero
                        } else {
                            space.lg
                        },
                ))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(color)),
        );
    }
    plot
}

/// One per-strip axis label: `v(out) max 1 V` in linear mode, or
/// `v(out) min -80 dB` in log mode.
fn waveform_strip_label(strip: &StripRange, scale: ScaleMode, unit: &str, upper: bool) -> String {
    let edge = if upper { "max" } else { "min" };
    let value = if upper {
        strip.value_max
    } else {
        strip.value_min
    };
    match scale {
        ScaleMode::LogDb => format!("{} {edge} {} dB", strip.signal, metric(value)),
        ScaleMode::Linear if unit.is_empty() => {
            format!("{} {edge} {}", strip.signal, metric(value))
        }
        ScaleMode::Linear => format!("{} {edge} {} {unit}", strip.signal, metric(value)),
    }
}

/// One histogram value-axis label: `v(out) min 0 V`, or without the unit
/// when the signal has none.
fn waveform_histogram_axis_label(name: &str, edge: &str, value: f64, unit: &str) -> String {
    if unit.is_empty() {
        format!("{name} {edge} {}", metric(value))
    } else {
        format!("{name} {edge} {} {unit}", metric(value))
    }
}

/// A single-sample marker (operating-point results have one point per node).
fn waveform_dot(name: &str, point: WaveformPoint, color: u32) -> impl IntoElement {
    div()
        .id(format!("waveform-dot-{name}-0"))
        .test_support()
        .absolute()
        .left(gpui_kit::px(point.x - space.hairline))
        .top(gpui_kit::px(point.y - space.hairline))
        .w(gpui_kit::px(space.half))
        .h(gpui_kit::px(space.half))
        .rounded(gpui_kit::px(radii.full))
        .bg(ink(color))
}

/// Clickable signal list: a visibility toggle and a selection row per signal.
fn waveform_signal_list(view: &WaveformView, cx: &mut Context<Workbench>) -> impl IntoElement {
    let mut list = div()
        .flex()
        .flex_col()
        .w_full()
        .gap(gpui_kit::px(space.hairline))
        .child(section_header("Signals"));

    for name in view.signals() {
        let visible = view.is_visible(name);
        let selected = view.selected() == Some(name);
        let color = waveform_color(
            view.signals()
                .iter()
                .position(|candidate| *candidate == name)
                .unwrap_or(0),
        );

        let toggle_name = name.to_string();
        let toggle = div()
            .id(format!("waveform-toggle-{name}"))
            .test_support()
            .role(Role::CheckBox)
            .aria_label(format!("toggle {name}"))
            .aria_toggled(if visible {
                Toggled::True
            } else {
                Toggled::False
            })
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<Workbench>| {
                    if let Some(waveform) = this.waveform.as_mut() {
                        waveform.toggle(&toggle_name);
                    }
                    cx.notify();
                },
            ))
            .w(gpui_kit::px(space.lg))
            .h(gpui_kit::px(space.lg))
            .rounded(gpui_kit::px(radii.sm))
            .border(gpui_kit::px(space.hairline))
            .border_color(ink(if visible {
                palette.accent
            } else {
                palette.border_strong
            }))
            .cursor_pointer()
            .bg(ink(if visible {
                palette.accent
            } else {
                palette.panel_raised
            }));

        let select_name = name.to_string();
        let row = div()
            .id(format!("waveform-select-{name}"))
            .test_support()
            .role(Role::ListItem)
            .aria_label(name.to_string())
            .aria_selected(selected)
            .on_click(cx.listener(
                move |this: &mut Workbench,
                      _: &ClickEvent,
                      _: &mut Window,
                      cx: &mut Context<Workbench>| {
                    if let Some(waveform) = this.waveform.as_mut() {
                        waveform.select(&select_name);
                    }
                    cx.notify();
                },
            ))
            .flex()
            .flex_row()
            .items_center()
            .gap(gpui_kit::px(space.sm))
            .h(gpui_kit::px(metrics.row_height))
            .px(gpui_kit::px(space.xs))
            .rounded(gpui_kit::px(radii.md))
            .cursor_pointer()
            .child(toggle)
            .child(
                div()
                    .w(gpui_kit::px(space.md))
                    .h(gpui_kit::px(space.hairline * metrics.stroke_strong))
                    .bg(ink(color)),
            )
            .child(
                Label::new(name.to_string())
                    .id(format!("waveform-signal-{name}"))
                    .text_size(gpui_kit::px(type_.label)),
            );
        list = list.child(if selected {
            row.bg(ink(palette.selection))
        } else {
            row.hover(|style| style.bg(ink(palette.hover)))
        });
    }
    list
}

/// One device-symbol primitive inside an instance card, positioned in
/// card-local coordinates (the card sits at the instance rectangle origin).
fn device_symbol_shape(
    instance: &SceneInstance,
    index: usize,
    shape: DeviceShape,
    rect: crate::schematic_scene::Rect,
) -> impl IntoElement {
    let stroke = palette.wire;
    match shape {
        DeviceShape::Line { from, to } => {
            let (x, y, width, height) = if from.y == to.y {
                (
                    from.x.min(to.x),
                    from.y,
                    (to.x - from.x).abs().max(space.hairline),
                    space.hairline,
                )
            } else {
                (
                    from.x,
                    from.y.min(to.y),
                    space.hairline,
                    (to.y - from.y).abs().max(space.hairline),
                )
            };
            div()
                .id(format!("schematic-symbol-{}-{index}", instance.name()))
                .test_support()
                .absolute()
                .left(gpui_kit::px(x - rect.x))
                .top(gpui_kit::px(y - rect.y))
                .w(gpui_kit::px(width))
                .h(gpui_kit::px(height))
                .bg(ink(stroke))
        }
        DeviceShape::Rect { rect: outline } => div()
            .id(format!("schematic-symbol-{}-{index}", instance.name()))
            .test_support()
            .absolute()
            .left(gpui_kit::px(outline.x - rect.x))
            .top(gpui_kit::px(outline.y - rect.y))
            .w(gpui_kit::px(outline.width.max(space.hairline)))
            .h(gpui_kit::px(outline.height.max(space.hairline)))
            .border(gpui_kit::px(space.hairline))
            .border_color(ink(stroke)),
        DeviceShape::Circle { center, radius } => div()
            .id(format!("schematic-symbol-{}-{index}", instance.name()))
            .test_support()
            .absolute()
            .left(gpui_kit::px(center.x - radius - rect.x))
            .top(gpui_kit::px(center.y - radius - rect.y))
            .w(gpui_kit::px(radius * 2.0))
            .h(gpui_kit::px(radius * 2.0))
            .rounded(gpui_kit::px(radii.full))
            .border(gpui_kit::px(space.hairline))
            .border_color(ink(stroke)),
    }
}

/// One thin div per orthogonal wire segment; clicking it cross-probes its net,
/// and in Probe mode pins that net to the active highlight group.
fn wire_segment(
    wire: &WireSegment,
    index: usize,
    cross_probed: bool,
    viewport: CanvasViewport,
    highlights: &HighlightGroups,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let from = wire.from();
    let to = wire.to();
    let (from_x, from_y) = viewport.map(from.x, from.y);
    let (to_x, to_y) = viewport.map(to.x, to.y);
    let net = wire.net().to_string();
    let group = highlights.group_of(wire.net());
    let dimmed = !highlights.is_empty() && group.is_none();
    let color = match group {
        Some(group) => highlights.color(group),
        None if dimmed => palette.border_strong,
        None if cross_probed => palette.probe,
        None => palette.wire,
    };
    let mut segment = div()
        .id(format!("schematic-wire-{}-{index}", wire.net()))
        .test_support()
        .role(Role::ListItem)
        .aria_label(format!("wire {}", wire.net()))
        .aria_selected(cross_probed)
        .cursor_pointer()
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  _: &mut Window,
                  cx: &mut Context<Workbench>| {
                if this.mode() == CanvasMode::Probe {
                    this.probe_net(&net);
                } else {
                    this.probe_schematic_net(&net);
                }
                cx.notify();
            },
        ))
        .absolute()
        .left(gpui_kit::px(from_x.min(to_x)))
        .top(gpui_kit::px(from_y.min(to_y)))
        .w(gpui_kit::px((to_x - from_x).abs().max(space.hairline)))
        .h(gpui_kit::px((to_y - from_y).abs().max(space.hairline)))
        .bg(ink(color));
    if let Some(group) = group {
        segment = segment.aria_description(format!("highlight group {group}"));
    } else if dimmed {
        segment = segment.aria_description("dimmed").opacity(ds::opacity::DIM);
    }
    segment
}

/// One absolutely positioned, clickable instance box with pin dots.
#[allow(clippy::too_many_arguments)]
fn instance_box(
    instance: &SceneInstance,
    selected: bool,
    cross_probed: bool,
    viewport: CanvasViewport,
    pending_pin: Option<&(String, usize)>,
    selected_pins: &[(String, usize)],
    highlights: &HighlightGroups,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let name = instance.name().to_string();
    let rect = instance.rect();
    let (left, top) = viewport.map(rect.x, rect.y);
    let subtitle = if instance.model().is_empty() {
        instance.master().to_string()
    } else {
        instance.model().to_string()
    };
    let group = instance
        .pins()
        .iter()
        .find_map(|pin| highlights.group_of(pin.terminal()));
    let dimmed = !highlights.is_empty() && group.is_none();
    let highlight_color = group.map(|group| highlights.color(group));
    let click_name = name.clone();
    let drag_name = name.clone();
    let on_mouse_down = cx.listener(
        move |this: &mut Workbench,
              event: &MouseDownEvent,
              window: &mut Window,
              cx: &mut Context<Workbench>| {
            this.focus_shell(window, cx);
            // Move mode only: pressing the card starts a drag (the click
            // that follows a press without movement still just selects).
            // Pin presses bubble here too, which is harmless in Move mode.
            if this.mode() == CanvasMode::Move {
                this.begin_drag_move(&drag_name, event.position);
                cx.notify();
            }
        },
    );
    let on_click = cx.listener(
        move |this: &mut Workbench,
              event: &ClickEvent,
              window: &mut Window,
              cx: &mut Context<Workbench>| {
            this.focus_shell(window, cx);
            this.selection = None;
            let mode = this
                .schematic
                .as_ref()
                .map(|canvas| canvas.mode)
                .unwrap_or(CanvasMode::Select);
            if mode != CanvasMode::Measure && mode != CanvasMode::Probe {
                let shift = event.modifiers().shift && mode == CanvasMode::Select;
                this.select_instance(&click_name, shift);
            }
            cx.notify();
        },
    );

    let label = if cross_probed {
        format!("{name} \u{b7} cross-probe")
    } else {
        name.clone()
    };
    let mut card = div()
        .id(format!("schematic-instance-{name}"))
        .test_support()
        .role(Role::ListItem)
        .aria_label(label)
        .aria_selected(selected)
        .tab_index(0)
        .on_mouse_down(MouseButton::Left, on_mouse_down)
        .on_click(on_click)
        .absolute()
        .left(gpui_kit::px(left))
        .top(gpui_kit::px(top))
        .w(gpui_kit::px(viewport.map_len(rect.width)))
        .h(gpui_kit::px(viewport.map_len(rect.height)))
        .rounded(gpui_kit::px(radii.md))
        .border(gpui_kit::px(space.hairline))
        .cursor_pointer()
        .bg(if selected {
            ink(palette.selection)
        } else if let Some(color) = highlight_color {
            wash(color, ds::alpha::LIGHT)
        } else if cross_probed {
            ink(palette.probe_soft)
        } else {
            ink(palette.device_fill)
        })
        .border_color(ink(if selected {
            palette.selection_border
        } else if let Some(color) = highlight_color {
            color
        } else if cross_probed {
            palette.probe
        } else {
            palette.border_strong
        }))
        .hover(|style| style.bg(ink(palette.hover)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(gpui_kit::px(space.hairline))
                .p(gpui_kit::px(space.xs))
                .overflow_hidden()
                .child(
                    Label::new(name.clone())
                        .id(format!("schematic-instance-{name}-title"))
                        .font_weight(type_.weight_semibold.into())
                        .text_size(gpui_kit::px(type_.label)),
                )
                .child(
                    Label::new(subtitle)
                        .id(format!("schematic-instance-{name}-model"))
                        .text_size(gpui_kit::px(type_.caption))
                        .text_color(ink(palette.muted)),
                ),
        );

    for pin in instance.pins() {
        let pin_selected = selected_pins
            .iter()
            .any(|(name, index)| name == instance.name() && *index == pin.index());
        card = card.child(pin_dot(
            instance,
            pin,
            pin_selected,
            viewport,
            pending_pin,
            highlights,
            cx,
        ));
        if let Some(annotation) = pin.annotation() {
            card = card.child(pin_annotation(instance, pin, annotation, viewport));
        }
    }
    for (index, shape) in instance.symbol_shapes().into_iter().enumerate() {
        card = card.child(device_symbol_shape(instance, index, shape, rect));
    }
    if let Some(group) = group {
        card = card.aria_description(format!("highlight group {group}"));
    } else if dimmed {
        card = card.aria_description("dimmed").opacity(ds::opacity::DIM);
    }
    card
}

/// A terminal pin dot, positioned inside its instance box.
///
/// In Wire mode clicking a pin arms it and a second pin connects both
/// terminals; in Probe mode clicking a pin highlights its whole net; in
/// Select mode clicking a pin pin-selects just that pin (and stops the
/// click reaching the instance box, which would select the instance).
fn pin_dot(
    instance: &SceneInstance,
    pin: &ScenePin,
    selected: bool,
    viewport: CanvasViewport,
    pending_pin: Option<&(String, usize)>,
    highlights: &HighlightGroups,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let rect = instance.rect();
    let (pin_x, pin_y) = viewport.map(pin.position().x, pin.position().y);
    let (box_x, box_y) = viewport.map(rect.x, rect.y);
    let index = pin.index();
    let pending =
        pending_pin.is_some_and(|(name, armed)| name == instance.name() && *armed == index);
    let instance_name = instance.name().to_string();
    let pin_drag = (instance_name.clone(), index);
    let on_pin_mouse_down = cx.listener(
        move |this: &mut Workbench,
              event: &MouseDownEvent,
              window: &mut Window,
              cx: &mut Context<Workbench>| {
            this.focus_shell(window, cx);
            // Wire mode only: pressing a pin starts a press-drag-release
            // gesture. A press released without moving falls through to
            // the click-click gesture in the pin's on_click below.
            if this.mode() == CanvasMode::Wire {
                this.begin_wire_drag(pin_drag.clone(), event.position);
                cx.notify();
            }
        },
    );
    let terminal = pin.terminal().to_string();
    let group = highlights.group_of(pin.terminal());
    let fill = if pending {
        palette.warning
    } else if selected {
        palette.selection_border
    } else {
        group
            .map(|group| highlights.color(group))
            .unwrap_or(palette.pin)
    };
    // Pin dots sit on the box edge, so half of a dot would fall outside the
    // card and become unclickable. Keep the whole 2*PIN_RADIUS target inside.
    let dot_x = (pin_x - box_x - PIN_RADIUS).clamp(
        0.0,
        (viewport.map_len(rect.width) - PIN_RADIUS * 2.0).max(0.0),
    );
    let dot_y = (pin_y - box_y - PIN_RADIUS).clamp(
        0.0,
        (viewport.map_len(rect.height) - PIN_RADIUS * 2.0).max(0.0),
    );
    div()
        .id(format!("schematic-pin-{}-{}", instance.name(), index))
        .test_support()
        .role(Role::Button)
        .aria_label(format!("{} terminal {}", pin.terminal(), index))
        .aria_selected(selected)
        .on_click(cx.listener(
            move |this: &mut Workbench,
                  _: &ClickEvent,
                  window: &mut Window,
                  cx: &mut Context<Workbench>| {
                this.focus_shell(window, cx);
                match this.mode() {
                    CanvasMode::Wire => this.pin_clicked(&instance_name, index),
                    CanvasMode::Probe => this.probe_net(&terminal),
                    CanvasMode::Select => {
                        this.select_pin(&instance_name, index);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
                cx.notify();
            },
        ))
        .on_mouse_down(MouseButton::Left, on_pin_mouse_down)
        .absolute()
        .left(gpui_kit::px(dot_x))
        .top(gpui_kit::px(dot_y))
        .w(gpui_kit::px(PIN_RADIUS * 2.0))
        .h(gpui_kit::px(PIN_RADIUS * 2.0))
        .rounded(gpui_kit::px(radii.full))
        .border(gpui_kit::px(space.hairline))
        .border_color(ink(if pending {
            palette.panel_raised
        } else if selected {
            palette.selection_border
        } else {
            palette.pin
        }))
        .cursor_pointer()
        .bg(ink(fill))
        .opacity(if !highlights.is_empty() && group.is_none() {
            ds::opacity::DIM
        } else {
            ds::opacity::FULL
        })
}

/// A pin's voltage annotation (`<net> <volts>`), beside its pin dot.
fn pin_annotation(
    instance: &SceneInstance,
    pin: &ScenePin,
    text: &str,
    viewport: CanvasViewport,
) -> impl IntoElement {
    let rect = instance.rect();
    let (pin_x, pin_y) = viewport.map(pin.position().x, pin.position().y);
    let (box_x, box_y) = viewport.map(rect.x, rect.y);
    let x = match pin.side() {
        PinSide::Left => pin_x - box_x + PIN_RADIUS * 2.0 + space.half,
        PinSide::Right => pin_x - box_x - metrics.pin_annotation_width,
    };
    Label::new(text.to_string())
        .id(format!(
            "schematic-pin-annotation-{}-{}",
            instance.name(),
            pin.index()
        ))
        .absolute()
        .left(gpui_kit::px(x))
        .top(gpui_kit::px(pin_y - box_y - space.sm))
        .text_size(gpui_kit::px(type_.caption))
        .text_color(ink(palette.muted))
}

/// Borrowed panels the inspector renders.
struct InspectorPanels<'a> {
    snapshot: Option<&'a ProjectSnapshot>,
    selection: Option<&'a Selection>,
    schematic: Option<&'a SchematicCanvas>,
    layout: Option<&'a LayoutCanvas>,
    symbol: Option<&'a SymbolCanvas>,
    waveform: Option<&'a WaveformView>,
    waveform_x_input: Option<&'a Entity<InputState>>,
    waveform_level_input: Option<&'a Entity<InputState>>,
    waveform_error: Option<&'a str>,
    markers: &'a MarkerDb,
    marker_selected: Option<MarkerId>,
    marker_waiver_reason: Option<&'a Entity<InputState>>,
    multi_target: Option<MultiTarget>,
    multi_fields: Vec<CommonField>,
    multi_inputs: &'a BTreeMap<String, Entity<InputState>>,
    multi_error: Option<&'a str>,
    cross_probe: Option<&'a CrossProbe>,
    last_error: Option<&'a str>,
    pending_pin: Option<&'a (String, usize)>,
    pending_merge: Option<&'a PendingMerge>,
    highlights: &'a HighlightGroups,
    /// Net name of the selected schematic label, if any.
    selected_label: Option<String>,
    /// Pin-selection text of the schematic canvas (a bus glyph or a
    /// single pin), if any pin is selected.
    pin_selection: Option<String>,
}

/// Hierarchy labels of a layout canvas's primary selection: a shape's
/// [`crate::cross_probe::shape_labels`], or an instance occurrence's
/// instance-path names.
fn layout_selection_labels(canvas: &LayoutCanvas) -> Option<BTreeSet<String>> {
    match canvas.selected.as_ref()? {
        LayoutSelection::Shape(key) => canvas
            .scene
            .shape(key)
            .map(crate::cross_probe::shape_labels),
        LayoutSelection::Instance(path) => Some(path.iter().cloned().collect()),
    }
}

fn inspector(panels: InspectorPanels<'_>, cx: &mut Context<Workbench>) -> impl IntoElement {
    let InspectorPanels {
        snapshot,
        selection,
        schematic,
        layout,
        symbol,
        waveform,
        waveform_x_input,
        waveform_level_input,
        waveform_error,
        markers,
        marker_selected,
        marker_waiver_reason,
        multi_target,
        multi_fields,
        multi_inputs,
        multi_error,
        cross_probe,
        last_error,
        pending_pin,
        pending_merge,
        highlights,
        selected_label,
        pin_selection,
    } = panels;

    let mut panel = div()
        .id("inspector")
        .role(Role::Complementary)
        .aria_label("Inspector")
        .flex()
        .flex_col()
        .w(gpui_kit::px(metrics.inspector_width))
        .h_full()
        .bg(ink(palette.panel))
        .border_l(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .overflow_y_scroll();

    if let Some(error) = last_error {
        panel = panel.child(
            div()
                .m(gpui_kit::px(space.md))
                .p(gpui_kit::px(space.sm))
                .rounded(gpui_kit::px(radii.md))
                .border(gpui_kit::px(space.hairline))
                .border_color(ink(palette.error))
                .bg(wash(palette.error, ds::alpha::FAINT))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(gpui_kit::px(space.xs))
                .child(
                    Label::new(format!("error: {error}"))
                        .id("inspector-error")
                        .text_size(gpui_kit::px(type_.label))
                        .text_color(ink(palette.error)),
                )
                .child(
                    Button::new("inspector-error-dismiss")
                        .label("Dismiss")
                        .compact()
                        .tooltip("Clear this message")
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                this.last_error = None;
                                cx.notify();
                            },
                        )),
                ),
        );
    }

    if let Some(pending) = pending_merge {
        panel = panel.child(
            div()
                .m(gpui_kit::px(space.md))
                .p(gpui_kit::px(space.sm))
                .rounded(gpui_kit::px(radii.md))
                .border(gpui_kit::px(space.hairline))
                .border_color(ink(palette.warning))
                .bg(wash(palette.warning, ds::alpha::FAINT))
                .flex()
                .flex_col()
                .gap(gpui_kit::px(space.xs))
                .child(
                    // gpui has no aria-live property; the Alert role is the
                    // live-region signal screen readers announce.
                    div()
                        .id("inspector-merge-warning")
                        .test_support()
                        .role(Role::Alert)
                        .aria_label(format!("merge warning: {}", pending.warning))
                        .text_size(gpui_kit::px(type_.label))
                        .text_color(ink(palette.warning))
                        .child(format!("merge warning: {}", pending.warning)),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(gpui_kit::px(space.xs))
                        .child(
                            Button::new("merge-confirm")
                                .label("Merge anyway")
                                .compact()
                                .on_click(cx.listener(
                                    |this: &mut Workbench,
                                     _: &ClickEvent,
                                     _: &mut Window,
                                     cx: &mut Context<Workbench>| {
                                        this.confirm_merge();
                                        cx.notify();
                                    },
                                )),
                        )
                        .child(
                            Button::new("merge-cancel")
                                .label("Cancel")
                                .compact()
                                .on_click(cx.listener(
                                    |this: &mut Workbench,
                                     _: &ClickEvent,
                                     _: &mut Window,
                                     cx: &mut Context<Workbench>| {
                                        this.cancel_merge();
                                        cx.notify();
                                    },
                                )),
                        ),
                ),
        );
    }

    // --- Properties ---
    let mut properties = div().flex().flex_col().gap(gpui_kit::px(space.hairline));
    match snapshot {
        Some(snapshot) => {
            properties = properties
                .child(info_row(
                    "inspector-project-name",
                    format!("name: {}", snapshot.name),
                ))
                .child(info_row(
                    "inspector-revision",
                    format!("revision: {}", snapshot.revision.to_unsigned_string()),
                ))
                .child(info_row(
                    "inspector-schema",
                    format!("schemaVersion: {}", snapshot.schema_version),
                ));
            match selection {
                Some(selected) => {
                    properties = properties
                        .child(info_row(
                            "inspector-kind",
                            format!("kind: {}", selected.kind.label()),
                        ))
                        .child(info_row(
                            "inspector-name",
                            format!("name: {}", selected.name),
                        ))
                        .child(info_row(
                            "inspector-id",
                            format!("id: {}", selected.id.to_hex()),
                        ));
                }
                None => {
                    properties =
                        properties.child(info_row("inspector-selection", "selection: none"));
                }
            }
        }
        None => {
            properties = properties.child(info_row("inspector-project-none", "nothing selected"));
        }
    }

    if let Some(canvas) = schematic.as_ref() {
        properties = properties.child(info_row(
            "inspector-schematic-name",
            format!("schematic: {}", canvas.scene.name()),
        ));
        if canvas.selected.len() > 1 {
            properties = properties.child(info_row(
                "inspector-multi-selection",
                format!("{} instances selected", canvas.selected.len()),
            ));
            let primary = canvas.selected.primary().map(str::to_string);
            for name in canvas.selected.iter() {
                let marker = if Some(name) == primary.as_deref() {
                    " \u{00b7} primary"
                } else {
                    ""
                };
                properties = properties.child(info_row(
                    format!("inspector-multi-{name}"),
                    format!("\u{00b7} {name}{marker}"),
                ));
            }
        } else if let Some(instance) = canvas
            .selected
            .iter()
            .next()
            .and_then(|name| canvas.scene.instance(name))
        {
            let terminals = instance
                .pins()
                .iter()
                .map(ScenePin::terminal)
                .collect::<Vec<_>>()
                .join(", ");
            let parameters = if instance.parameters().is_empty() {
                "none".to_string()
            } else {
                instance
                    .parameters()
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let model = if instance.model().is_empty() {
                "\u{2014}"
            } else {
                instance.model()
            };
            properties = properties
                .child(info_row(
                    "inspector-instance-name",
                    format!("name: {}", instance.name()),
                ))
                .child(info_row(
                    "inspector-instance-master",
                    format!("master: {}", instance.master()),
                ))
                .child(info_row(
                    "inspector-instance-model",
                    format!("model: {model}"),
                ))
                .child(info_row(
                    "inspector-instance-terminals",
                    format!("terminals: {terminals}"),
                ))
                .child(info_row(
                    "inspector-instance-parameters",
                    format!("parameters: {parameters}"),
                ));
        } else {
            properties = properties.child(info_row("inspector-instance-none", "instance: none"));
        }
    }

    if let Some(canvas) = layout.as_ref() {
        properties = properties.child(info_row(
            "inspector-layout-name",
            format!("layout: {}", canvas.scene.top()),
        ));
        if let Some(session) = canvas.session.as_ref() {
            properties = properties
                .child(info_row(
                    "inspector-layout-revision",
                    format!("revision: {}", session.revision),
                ))
                .child(info_row(
                    "inspector-layout-store",
                    format!("store: {}", session.name),
                ));
        }
        match canvas.selected.as_ref() {
            Some(LayoutSelection::Shape(key)) => match canvas.scene.shape(key) {
                Some(shape) => {
                    let bbox = shape.bbox();
                    properties = properties
                        .child(info_row(
                            "inspector-shape-cell",
                            format!("cell: {}", shape.cell_path_text()),
                        ))
                        .child(info_row(
                            "inspector-shape-layer",
                            format!("layer: {}/{}", shape.layer(), shape.datatype()),
                        ))
                        .child(info_row(
                            "inspector-shape-geometry",
                            format!("geometry: {}", shape.geometry_text()),
                        ))
                        .child(info_row(
                            "inspector-shape-bbox",
                            format!(
                                "bbox: x={:.1} y={:.1} w={:.1} h={:.1}",
                                bbox.x, bbox.y, bbox.width, bbox.height
                            ),
                        ));
                }
                None => {
                    properties = properties.child(info_row("inspector-shape-none", "shape: none"));
                }
            },
            Some(LayoutSelection::Instance(path)) => {
                let shapes: Vec<_> = canvas
                    .scene
                    .shapes()
                    .iter()
                    .filter(|shape| shape.instance_path().starts_with(path))
                    .collect();
                let bbox = shapes
                    .iter()
                    .map(|shape| shape.bbox())
                    .reduce(|a, b| a.union(&b));
                properties = properties
                    .child(info_row(
                        "inspector-layout-instance",
                        format!("instance: {}", path.join("/")),
                    ))
                    .child(info_row(
                        "inspector-layout-instance-shapes",
                        format!("shapes: {}", shapes.len()),
                    ));
                if let Some(transform) = canvas
                    .scene
                    .instances()
                    .iter()
                    .find(|row| {
                        row.path()
                            .get(1..)
                            .is_some_and(|suffix| suffix == path.as_slice())
                    })
                    .and_then(|row| row.transform())
                {
                    properties = properties.child(info_row(
                        "inspector-layout-instance-transform",
                        format!("transform: {}", transform_name(transform)),
                    ));
                }
                if let Some(bbox) = bbox {
                    properties = properties.child(info_row(
                        "inspector-layout-instance-bbox",
                        format!(
                            "bbox: x={:.1} y={:.1} w={:.1} h={:.1}",
                            bbox.x, bbox.y, bbox.width, bbox.height
                        ),
                    ));
                }
                properties = properties.child(info_row("inspector-shape-none", "shape: none"));
            }
            None => {
                properties = properties.child(info_row("inspector-shape-none", "shape: none"));
            }
        }
    }

    if let Some(canvas) = symbol.as_ref() {
        properties = properties.child(info_row(
            "inspector-symbol-name",
            format!("symbol: {}", canvas.scene.name()),
        ));
        if let Some(session) = canvas.session.as_ref() {
            properties = properties
                .child(info_row(
                    "inspector-symbol-revision",
                    format!("revision: {}", session.revision),
                ))
                .child(info_row(
                    "inspector-symbol-store",
                    format!("store: {}", session.name),
                ));
        }
        match canvas.selected {
            Some(SymbolElement::Pin(index)) => match canvas.scene.pin(index) {
                Some(pin) => {
                    properties = properties
                        .child(info_row(
                            "inspector-symbol-pin-name",
                            format!("pin: {}", pin.name()),
                        ))
                        .child(info_row(
                            "inspector-symbol-pin-direction",
                            format!("direction: {}", pin.direction().text()),
                        ))
                        .child(info_row(
                            "inspector-symbol-pin-position",
                            format!(
                                "position: ({}, {})",
                                pin.grid_position().0,
                                pin.grid_position().1
                            ),
                        ))
                        .child(info_row(
                            "inspector-symbol-pin-length",
                            format!("length: {}", pin.length()),
                        ))
                        .child(info_row(
                            "inspector-symbol-pin-shape",
                            format!("shape: {}", pin.shape().text()),
                        ));
                }
                None => {
                    properties =
                        properties.child(info_row("inspector-symbol-pin-none", "pin: none"));
                }
            },
            Some(SymbolElement::Shape(index)) => match canvas.scene.shape(index) {
                Some(shape) => {
                    let bounds = shape.bounds();
                    properties = properties
                        .child(info_row(
                            "inspector-symbol-shape",
                            format!("shape: {}", shape.description()),
                        ))
                        .child(info_row(
                            "inspector-symbol-shape-bbox",
                            format!(
                                "bbox: x={:.1} y={:.1} w={:.1} h={:.1}",
                                bounds.x, bounds.y, bounds.width, bounds.height
                            ),
                        ));
                }
                None => {
                    properties =
                        properties.child(info_row("inspector-symbol-shape-none", "shape: none"));
                }
            },
            None => {
                properties = properties.child(info_row(
                    "inspector-symbol-selection",
                    "symbol selection: none",
                ));
            }
        }
        match canvas.binding.as_ref() {
            Some(Ok(binding)) => {
                properties = properties.child(info_row(
                    "inspector-binding-summary",
                    format!("binding: {} pin(s)", binding.len()),
                ));
                for (index, assignment) in binding.assignments().iter().enumerate() {
                    properties = properties.child(info_row(
                        format!("inspector-binding-{index}"),
                        format!("{} \u{2192} {}", assignment.pin(), assignment.terminal()),
                    ));
                }
            }
            Some(Err(message)) => {
                properties = properties.child(
                    Label::new(format!("binding error: {message}"))
                        .id("inspector-binding-error")
                        .text_size(gpui_kit::px(type_.label))
                        .text_color(ink(palette.error)),
                );
            }
            None => {}
        }
    }

    // --- Highlights ---
    if !highlights.is_empty() {
        let mut nets = div().flex().flex_col().gap(gpui_kit::px(space.hairline));
        for group in 0..HighlightGroups::COUNT {
            let Some(net) = highlights.net(group) else {
                continue;
            };
            let instances = schematic
                .map(|canvas| {
                    canvas
                        .scene
                        .instances()
                        .iter()
                        .filter(|instance| instance.pins().iter().any(|pin| pin.terminal() == net))
                        .count()
                })
                .unwrap_or(0);
            let shapes = layout
                .map(|canvas| {
                    crate::cross_probe::matching_shapes(
                        &canvas.scene,
                        &crate::cross_probe::net_labels(net),
                    )
                    .len()
                })
                .unwrap_or(0);
            nets = nets.child(info_row(
                format!("highlight-summary-{group}"),
                format!(
                    "group {group} \u{00b7} {net} \u{00b7} schematic: {instances} instance(s) \u{00b7} layout: {shapes} shape(s)"
                ),
            ));
        }
        panel = panel.child(inspector_section("Highlights", nets));
    }

    panel = panel.child(inspector_section("Properties", properties));

    // --- Staged multi-edit ---
    if let Some(target) = multi_target.as_ref() {
        panel = panel.child(inspector_section(
            "Multi-edit",
            multi_edit_panel(target, &multi_fields, multi_inputs, multi_error, cx),
        ));
    }

    // --- Cross-probe ---
    //
    // Also carries the layout -> schematic cross-reference whenever a
    // layout shape or instance occurrence is selected. Matches come from
    // the open schematic canvas in this session, using the same
    // label-intersection predicate as schematic -> layout probing
    // (`schematic_instances_for_layout_shape`). Documented choice when no
    // schematic canvas is open: stored schematics are listed by name only
    // and which one (if any) belongs to this layout is not inferred, so
    // the row says "no schematic open" rather than guessing. When a
    // schematic is open but no instance shares a label with the selection,
    // it says "no matching schematic instance".
    if cross_probe.is_some()
        || pending_pin.is_some()
        || selected_label.is_some()
        || pin_selection.is_some()
        || layout.is_some_and(|canvas| canvas.selected.is_some())
    {
        let mut probe = div().flex().flex_col().gap(gpui_kit::px(space.hairline));
        if let Some(cross_probe) = cross_probe {
            probe = probe.child(info_row("inspector-cross-probe", cross_probe.describe()));
        }
        if let Some(net) = selected_label {
            probe = probe.child(info_row(
                "inspector-selected-label",
                format!("label: {net} (Delete removes it)"),
            ));
        }
        if let Some(selection) = pin_selection {
            probe = probe.child(info_row(
                "inspector-selected-pins",
                format!("selected: {selection}"),
            ));
        }
        if let Some((instance, index)) = pending_pin {
            probe = probe.child(info_row(
                "inspector-pending-pin",
                format!("wire: {instance}.{index} \u{2192} click a target pin (Esc cancels)"),
            ));
        }
        if let Some(layout_canvas) = layout
            && layout_canvas.selected.is_some()
        {
            let labels = layout_selection_labels(layout_canvas).unwrap_or_default();
            match schematic {
                None => {
                    probe = probe.child(info_row("inspector-cross-ref-none", "no schematic open"));
                }
                Some(canvas) => {
                    let matches = crate::cross_probe::schematic_instances_for_layout_shape(
                        &canvas.scene,
                        &labels,
                    );
                    if matches.is_empty() {
                        probe = probe.child(info_row(
                            "inspector-cross-ref-nomatch",
                            "no matching schematic instance",
                        ));
                    } else {
                        for name in matches {
                            let mut nets: Vec<&str> = Vec::new();
                            if let Some(instance) = canvas.scene.instance(&name) {
                                for pin in instance.pins() {
                                    if !nets.contains(&pin.terminal()) {
                                        nets.push(pin.terminal());
                                    }
                                }
                            }
                            let nets = nets.join(", ");
                            probe = probe.child(info_row(
                                format!("inspector-cross-ref-{name}"),
                                format!("{name}: {nets}"),
                            ));
                            let open_name = name.clone();
                            probe = probe.child(
                                Button::new(SharedString::from(format!(
                                    "inspector-cross-ref-open-{name}"
                                )))
                                .label("Open in schematic")
                                .compact()
                                .tooltip(format!("Open {name} in the schematic"))
                                .on_click(cx.listener(
                                    move |this: &mut Workbench,
                                          _: &ClickEvent,
                                          _: &mut Window,
                                          cx: &mut Context<Workbench>| {
                                        this.open_layout_match_in_schematic(&open_name);
                                        cx.notify();
                                    },
                                )),
                            );
                        }
                    }
                }
            }
        }
        panel = panel.child(inspector_section("Cross-probe", probe));
    }

    // --- Simulation ---
    let mut simulation = div().flex().flex_col().gap(gpui_kit::px(space.hairline));
    let mut has_simulation = false;
    if let Some(canvas) = schematic.as_ref()
        && let Some(summary) = canvas.simulation.as_ref()
    {
        has_simulation = true;
        simulation = simulation
            .child(info_row(
                "inspector-simulate-run",
                format!("run: {}", summary.run_id()),
            ))
            .child(info_row(
                "inspector-simulate-analysis",
                format!("analysis: {}", summary.analysis()),
            ));
        for (net, voltage) in summary.node_voltages() {
            simulation = simulation.child(info_row(
                format!("inspector-net-{net}"),
                format!("{net} = {}", voltage_text(*voltage)),
            ));
        }
    }
    if let Some(view) = waveform {
        has_simulation = true;
        simulation = simulation
            .child(info_row(
                "inspector-waveform-run",
                format!("results: {}", view.results().manifest().run_id),
            ))
            .child(info_row(
                "inspector-waveform-signals",
                format!("signals: {}", view.signals().len()),
            ));
        match view
            .selected()
            .and_then(|name| view.stats(name).map(|stats| (name, stats)))
        {
            Some((name, stats)) => {
                simulation = simulation
                    .child(info_row(
                        "inspector-waveform-signal",
                        format!("signal: {name}"),
                    ))
                    .child(info_row(
                        "inspector-waveform-min",
                        format!("min: {}", metric(stats.min)),
                    ))
                    .child(info_row(
                        "inspector-waveform-max",
                        format!("max: {}", metric(stats.max)),
                    ))
                    .child(info_row(
                        "inspector-waveform-mean",
                        format!("mean: {}", metric(stats.mean)),
                    ))
                    .child(info_row(
                        "inspector-waveform-rms",
                        format!("rms: {}", metric(stats.rms)),
                    ))
                    .child(info_row(
                        "inspector-waveform-samples",
                        format!("samples: {}", stats.samples),
                    ));
            }
            None => {
                simulation =
                    simulation.child(info_row("inspector-waveform-signal", "signal: none"));
            }
        }
    }
    if has_simulation {
        panel = panel.child(inspector_section("Simulation", simulation));
    }

    // --- Cursors and measurements ---
    if let Some(view) = waveform {
        panel = panel.child(inspector_section(
            "Cursors",
            waveform_cursor_inspector(view, waveform_x_input, waveform_error, cx),
        ));
        panel = panel.child(inspector_section(
            "Measurement",
            waveform_measurement_inspector(view, waveform_level_input, cx),
        ));
    }

    // --- Markers ---
    if !markers.is_empty() {
        let mut section = div().flex().flex_col().gap(gpui_kit::px(space.hairline));
        section = section.child(info_row(
            "inspector-drc-count",
            format!(
                "markers: {} \u{00b7} {} group(s)",
                markers.len(),
                markers.groups().len()
            ),
        ));
        match marker_selected.and_then(|id| markers.get(id)) {
            Some(marker) => {
                let tags = markers.tags(marker.id);
                section = section
                    .child(info_row(
                        "inspector-drc-run",
                        format!("{} run: {}", marker.source.label(), marker.run.run_id),
                    ))
                    .child(info_row(
                        "inspector-drc-layout",
                        format!("revision: {}", marker.run.revision),
                    ))
                    .child(info_row(
                        "inspector-marker-source",
                        format!("source: {}", marker.source.label()),
                    ))
                    .child(info_row(
                        "inspector-marker-id",
                        format!("id: {}", marker.id.short()),
                    ))
                    .child(info_row(
                        "inspector-drc-rule",
                        format!("rule: {}", marker.rule),
                    ))
                    .child(info_row(
                        "inspector-drc-kind",
                        format!(
                            "kind: {}",
                            marker.kind.as_deref().unwrap_or(marker.source.label())
                        ),
                    ))
                    .child(info_row(
                        "inspector-drc-cell",
                        match &marker.anchor {
                            MarkerAnchor::Net(net) => format!("net: {net}"),
                            MarkerAnchor::CellPath(path) => format!("cell: {path}"),
                            MarkerAnchor::None => "anchor: \u{2014}".to_string(),
                        },
                    ))
                    .child(info_row(
                        "inspector-drc-marker",
                        format!("marker: {}", marker_geometry_text(marker.geometry)),
                    ))
                    .child(info_row(
                        "inspector-drc-layers",
                        format!(
                            "layers: {}",
                            if marker.layers.is_empty() {
                                "none".to_string()
                            } else {
                                marker.layers.join(", ")
                            }
                        ),
                    ))
                    .child(info_row(
                        "inspector-drc-message",
                        format!("message: {}", marker.message),
                    ))
                    .child(info_row(
                        "inspector-marker-tags",
                        format!(
                            "tags: visited={} important={} waived={}",
                            tags.visited, tags.important, tags.waived
                        ),
                    ));
                if let Some(waiver) = markers.waiver(marker.id) {
                    section = section.child(info_row(
                        "inspector-marker-waiver",
                        format!("waiver: {}", waiver.reason),
                    ));
                }
            }
            None => {
                section = section.child(info_row("inspector-drc-none", "marker: none"));
            }
        }
        if marker_selected.is_some() {
            if let Some(state) = marker_waiver_reason {
                section = section.child(
                    div().h(gpui_kit::px(metrics.field_height)).child(
                        Input::new(state)
                            .id("marker-waiver-reason")
                            .aria_label("Waiver reason"),
                    ),
                );
            }
            section = section.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(gpui_kit::px(space.xs))
                    .child(
                        Button::new("marker-waive")
                            .label("Waive")
                            .compact()
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 window: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    this.waive_selected_marker(window, cx);
                                    cx.notify();
                                },
                            )),
                    )
                    .child(
                        Button::new("marker-unwaive")
                            .label("Unwaive")
                            .compact()
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    this.unwaive_selected_marker();
                                    cx.notify();
                                },
                            )),
                    )
                    .child(
                        Button::new("marker-important")
                            .label("Important")
                            .compact()
                            .on_click(cx.listener(
                                |this: &mut Workbench,
                                 _: &ClickEvent,
                                 _: &mut Window,
                                 cx: &mut Context<Workbench>| {
                                    if let Some(id) = this.marker_selected {
                                        this.markers.toggle_important(id);
                                    }
                                    cx.notify();
                                },
                            )),
                    ),
            );
        }
        panel = panel.child(inspector_section("Markers", section));
    }

    // --- Editing forms ---
    if let Some(canvas) = schematic
        && canvas.session.is_some()
    {
        panel = panel.child(schematic_editor(canvas, cx));
    }
    if let Some(canvas) = layout
        && canvas.session.is_some()
    {
        panel = panel.child(layout_editor(canvas, cx));
    }
    if let Some(canvas) = symbol
        && canvas.session.is_some()
    {
        panel = panel.child(symbol_editor(canvas, cx));
    }

    panel
}

/// Cursor state, exact-X entry, and the per-signal readout table.
fn waveform_cursor_inspector(
    view: &WaveformView,
    x_input: Option<&Entity<InputState>>,
    error: Option<&str>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let pair = view.cursors();
    let mut section = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline))
        .child(info_row(
            "inspector-cursor-active",
            format!("active: {}", pair.active().label()),
        ))
        .child(info_row(
            "inspector-cursor-mode",
            format!(
                "mode: {} \u{00b7} {}",
                if pair.shared() {
                    "shared X"
                } else {
                    "independent X"
                },
                pair.snap().label()
            ),
        ))
        .child(info_row(
            "inspector-cursor-a-x",
            format!("A x: {}", metric(pair.a())),
        ))
        .child(info_row(
            "inspector-cursor-b-x",
            format!("B x: {}", metric(pair.b())),
        ))
        .child(info_row(
            "inspector-cursor-delta",
            format!("B - A: {}", metric(pair.delta())),
        ));

    if let Some(state) = x_input {
        section = section.child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(gpui_kit::px(space.sm))
                .child(text_field("waveform-x-input", "Exact X", state))
                .child(
                    Button::new("waveform-x-apply")
                        .label("Set X")
                        .compact()
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                this.apply_waveform_x(cx);
                            },
                        )),
                ),
        );
    }
    if let Some(error) = error {
        section = section.child(
            Label::new(format!("error: {error}"))
                .id("waveform-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }

    section = section.child(info_row(
        "inspector-readout-header",
        "readout: signal [unit] \u{00b7} A \u{00b7} B \u{00b7} \u{0394} \u{00b7} slope",
    ));
    let readout = view.cursor_readout();
    if readout.is_empty() {
        section = section.child(info_row(
            "inspector-readout-empty",
            "readout: no visible signal",
        ));
    }
    for row in readout {
        section = section.child(info_row(
            format!("waveform-readout-{}", row.signal),
            readout_text(&row),
        ));
    }
    section
}

/// One readout row: `v(out) [V]: A 1 · B 2 · Δ 1 · slope 1`, with `*` marking
/// an interpolated cursor value and an em dash for undefined entries.
fn readout_text(row: &crate::waveform_view::CursorReadout) -> String {
    let value = |value: Option<f64>, interpolated: bool| match value {
        Some(value) => format!("{}{}", metric(value), if interpolated { "*" } else { "" }),
        None => "\u{2014}".to_string(),
    };
    let plain = |value: Option<f64>| value.map(metric).unwrap_or_else(|| "\u{2014}".to_string());
    format!(
        "{} [{}]: A {} \u{00b7} B {} \u{00b7} \u{0394} {} \u{00b7} slope {}",
        row.signal,
        row.unit,
        value(row.value_a, row.a_interpolated),
        value(row.value_b, row.b_interpolated),
        plain(row.delta),
        plain(row.slope),
    )
}

/// Template picker, live preview value, provenance, and level entry.
fn waveform_measurement_inspector(
    view: &WaveformView,
    level_input: Option<&Entity<InputState>>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let selection = view.measurement();
    let preview = measurement_preview(view, selection.template);
    let mut picker = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .gap(gpui_kit::px(space.xs));
    for template in MeasurementTemplate::ALL {
        picker = picker.child(waveform_chip(
            format!("waveform-template-{}", template.name()),
            template.name().to_string(),
            template == selection.template,
            cx,
            move |workbench: &mut Workbench| {
                if let Some(view) = workbench.waveform.as_mut() {
                    view.set_measurement_template(template);
                }
            },
        ));
    }

    let value = match preview.value {
        Some(value) => format!(
            "{} = {} {}",
            preview.template.name(),
            metric(value),
            preview.unit
        ),
        None => format!("{}: no value", preview.template.name()),
    };
    let mut section = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline))
        .child(picker)
        .child(info_row("waveform-measure-value", value))
        .child(
            Label::new(preview.template.description())
                .id("waveform-measure-formula")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
        );
    if let Some(error) = &preview.error {
        section = section.child(
            Label::new(format!("reason: {error}"))
                .id("waveform-measure-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    section = section.child(
        Label::new(preview.provenance)
            .id("waveform-measure-provenance")
            .text_size(gpui_kit::px(type_.caption))
            .text_color(ink(palette.muted)),
    );
    if let Some(state) = level_input {
        section = section.child(
            div()
                .flex()
                .flex_row()
                .items_end()
                .gap(gpui_kit::px(space.sm))
                .child(text_field("waveform-level-input", "Level (0-1)", state))
                .child(
                    Button::new("waveform-level-apply")
                        .label("Apply")
                        .compact()
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                this.apply_waveform_level(cx);
                            },
                        )),
                ),
        );
    }
    section
}

/// Field kind shared by a set of values: a unit only when every value parses
/// as a SPICE number, text otherwise.
fn common_kind(values: &[String]) -> FieldKind {
    if !values.is_empty()
        && values
            .iter()
            .all(|value| infer_kind(value) == FieldKind::Unit)
    {
        FieldKind::Unit
    } else {
        FieldKind::Text
    }
}

/// Top-left corner of a geometry in database units.
fn geometry_origin(geometry: &Geometry) -> (i64, i64) {
    match geometry {
        Geometry::Rectangle(rect) => (rect.min_x, rect.min_y),
        Geometry::Path { points, .. } | Geometry::Polygon(points) => points
            .iter()
            .copied()
            .fold((i64::MAX, i64::MAX), |(x, y), (point_x, point_y)| {
                (x.min(point_x), y.min(point_y))
            }),
    }
}

/// Common editable fields of selected schematic instances.
///
/// A field is common when every selected instance has it; a parameter appears
/// only when every instance carries that parameter key.
fn schematic_fields(instances: &[&SceneInstance]) -> Vec<CommonField> {
    if instances.is_empty() {
        return Vec::new();
    }
    let mut fields = Vec::new();

    if let Some(field) = common_field(
        "master",
        FieldKind::Text,
        instances
            .iter()
            .map(|instance| instance.master().to_string()),
    ) {
        fields.push(field);
    }
    let models: Vec<String> = instances
        .iter()
        .map(|instance| instance.model().to_string())
        .collect();
    if let Some(field) = common_field("model", common_kind(&models), models) {
        fields.push(field);
    }
    if let Some(field) = common_field(
        "terminals",
        FieldKind::CommaList,
        instances.iter().map(|instance| {
            instance
                .pins()
                .iter()
                .map(ScenePin::terminal)
                .collect::<Vec<_>>()
                .join(",")
        }),
    ) {
        fields.push(field);
    }

    let common_keys: Vec<String> = instances
        .iter()
        .flat_map(|instance| instance.parameters().keys().cloned())
        .filter(|key| {
            instances
                .iter()
                .all(|instance| instance.parameters().contains_key(key))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    for key in common_keys {
        let values: Vec<String> = instances
            .iter()
            .map(|instance| instance.parameters().get(&key).cloned().unwrap_or_default())
            .collect();
        if let Some(field) = common_field(format!("param:{key}"), common_kind(&values), values) {
            fields.push(field);
        }
    }
    fields
}

/// Staged multi-edit panel: common fields with mixed values, per-field
/// staging, revert, and Apply / Apply-to-all.
fn multi_edit_panel(
    target: &MultiTarget,
    fields: &[CommonField],
    inputs: &BTreeMap<String, Entity<InputState>>,
    error: Option<&str>,
    cx: &mut Context<Workbench>,
) -> impl IntoElement {
    let mut staged = StagedEdit::new(fields);
    for field in fields {
        if let Some(input) = inputs.get(&field.key) {
            let text = input.read(cx).value().to_string();
            if !text.is_empty() {
                staged.stage(&field.key, &text);
            }
        }
    }

    let mut section = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .mt(gpui_kit::px(space.sm))
        .child(section_header("Multi-edit"))
        .child(info_row(
            "multi-status",
            format!(
                "{} \u{00b7} {} staged{}",
                target.label(),
                staged.staged().len(),
                if staged.is_valid() {
                    ""
                } else {
                    " \u{00b7} invalid"
                }
            ),
        ));

    for field in fields {
        let key = field.key.clone();
        let mut row = div()
            .flex()
            .flex_col()
            .gap(gpui_kit::px(space.hairline))
            .child(info_row(
                format!("multi-value-{}", field.key),
                format!("{}: {}", field.key, field.value.display()),
            ));
        if let Some(input) = inputs.get(&field.key) {
            let revert_key = key.clone();
            let apply_key = key.clone();
            row = row.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(gpui_kit::px(space.hairline))
                    .child(
                        div()
                            .h(gpui_kit::px(metrics.field_height))
                            .flex_grow(1.0)
                            .child(
                                Input::new(input)
                                    .id(format!("multi-field-{key}"))
                                    .aria_label(format!("{key} value")),
                            ),
                    )
                    .child(
                        Button::new(format!("multi-field-revert-{key}"))
                            .label("Revert")
                            .compact()
                            .on_click(cx.listener(
                                move |this: &mut Workbench,
                                      _: &ClickEvent,
                                      window: &mut Window,
                                      cx: &mut Context<Workbench>| {
                                    if let Some(input) = this.multi_inputs.get(&revert_key) {
                                        input.update(cx, |state, cx| {
                                            state.set_value("", window, cx)
                                        });
                                    }
                                    cx.notify();
                                },
                            )),
                    )
                    .child(
                        Button::new(format!("multi-field-apply-{key}"))
                            .label("Apply to all")
                            .compact()
                            .on_click(cx.listener(
                                move |this: &mut Workbench,
                                      _: &ClickEvent,
                                      window: &mut Window,
                                      cx: &mut Context<Workbench>| {
                                    this.apply_multi_field(&apply_key, window, cx);
                                },
                            )),
                    ),
            );
        }
        if let Some(staged_field) = staged.field(&field.key)
            && let Some(message) = staged_field.error.as_deref()
        {
            row = row.child(
                Label::new(message)
                    .id(format!("multi-field-error-{}", field.key))
                    .text_size(gpui_kit::px(type_.caption))
                    .text_color(ink(palette.error)),
            );
        }
        section = section.child(row);
    }

    section = section.child(
        div()
            .flex()
            .flex_row()
            .gap(gpui_kit::px(space.xs))
            .child(
                Button::new("multi-revert-all")
                    .label("Revert all")
                    .compact()
                    .on_click(cx.listener(
                        |this: &mut Workbench,
                         _: &ClickEvent,
                         window: &mut Window,
                         cx: &mut Context<Workbench>| {
                            for input in this.multi_inputs.values() {
                                input.update(cx, |state, cx| state.set_value("", window, cx));
                            }
                            this.multi_error = None;
                            cx.notify();
                        },
                    )),
            )
            .child(
                Button::new("multi-apply")
                    .label("Apply")
                    .compact()
                    .on_click(cx.listener(
                        |this: &mut Workbench,
                         _: &ClickEvent,
                         window: &mut Window,
                         cx: &mut Context<Workbench>| {
                            this.apply_multi_edit(window, cx);
                        },
                    )),
            ),
    );
    if let Some(error) = error {
        section = section.child(
            Label::new(format!("apply: {error}"))
                .id("multi-error")
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.error)),
        );
    }
    section
}

/// One metadata line in the inspector.
fn info_row(id: impl Into<gpui_kit::ElementId>, text: impl Into<SharedString>) -> impl IntoElement {
    Label::new(text)
        .id(id.into())
        .text_size(gpui_kit::px(type_.label))
        .text_color(ink(palette.text))
}

/// A titled inspector section with a hairline rule below it.
fn inspector_section(title: &'static str, body: impl IntoElement) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.hairline))
        .px(gpui_kit::px(space.md))
        .py(gpui_kit::px(space.xs))
        .border_b(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .child(section_header(title))
        .child(body)
}

/// Editing controls for the opened schematic: add form, remove, parameters.
///
/// The forms are real gpui-kit [`Input`] fields bound to the session's
/// [`InputState`]s; a button reads them and runs the corresponding
/// revision-checked workbench action.
fn schematic_editor(schematic: &SchematicCanvas, cx: &mut Context<Workbench>) -> impl IntoElement {
    let mut section = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .p(gpui_kit::px(space.md))
        .border_b(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .child(section_header("Schematic edit"));

    let Some(session) = schematic.session.as_ref() else {
        return section.child(
            Label::new("read-only")
                .id("inspector-schematic-readonly")
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        );
    };
    section = section.child(info_row(
        "inspector-schematic-revision",
        format!("revision: {}", session.revision),
    ));
    section = section
        .child(info_row(
            "inspector-schematic-store",
            format!("store: {}", session.name),
        ))
        .child(
            // Fixed operating-point analysis with the shared default packages;
            // the summary is kept in the canvas, not persisted to the store.
            Button::new("simulate-schematic")
                .label("Simulate")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.simulate_open_schematic();
                        cx.notify();
                    },
                )),
        );
    let Some(form) = session.form.as_ref() else {
        return section;
    };
    let selected = schematic.selected_one().map(str::to_string);

    section = section
        .child(section_header("Add instance"))
        .child(field_row([
            text_field("add-instance-name", "name", &form.add_name),
            text_field("add-instance-master", "master", &form.add_master),
        ]))
        .child(field_row([
            text_field("add-instance-terminals", "terminals", &form.add_terminals),
            text_field("add-instance-model", "model/value", &form.add_model),
        ]))
        .child(
            Button::new("add-instance-apply")
                .label("Add")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.apply_add_form(window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(
            Button::new("remove-selected")
                .label("Remove selected")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.remove_selected();
                        cx.notify();
                    },
                )),
        );

    if let Some(selected) = selected {
        section = section
            .child(Label::new(format!("editing: {selected}")).id("inspector-editing"))
            .child(field_row([
                text_field("parameter-key", "parameter", &form.parameter_key),
                text_field("parameter-value", "value", &form.parameter_value),
            ]))
            .child(
                Button::new("set-parameter-apply")
                    .label("Set parameter")
                    .on_click(cx.listener(
                        |this: &mut Workbench,
                         _: &ClickEvent,
                         window: &mut Window,
                         cx: &mut Context<Workbench>| {
                            this.apply_parameter_form(window, cx);
                            cx.notify();
                        },
                    )),
            )
            .child(
                Button::new("remove-parameter")
                    .label("Remove parameter")
                    .on_click(cx.listener(
                        |this: &mut Workbench,
                         _: &ClickEvent,
                         window: &mut Window,
                         cx: &mut Context<Workbench>| {
                            this.remove_parameter_form(window, cx);
                            cx.notify();
                        },
                    )),
            );
    }
    section
}

/// Availability of the stretch/chop/merge actions for the layout
/// selection: whether they are enabled, and the status text explaining
/// why not (no selection, a stale selection, or a non-rectangle shape).
/// For a rectangle the text names the first touching neighbour in shape
/// order (the merge target), or says there is none.
fn layout_shape_op_status(canvas: &LayoutCanvas) -> (bool, String) {
    let Some(session) = canvas.session.as_ref() else {
        return (false, "no editable layout is open".to_string());
    };
    let Some(key) = canvas.selected.as_ref().and_then(LayoutSelection::shape) else {
        return (
            false,
            "Stretch/chop/merge unavailable: no shape selected".to_string(),
        );
    };
    let Some(shape) = crate::layout_edit::shape_at(&session.layout, key) else {
        return (
            false,
            "Stretch/chop/merge unavailable: selected shape no longer exists".to_string(),
        );
    };
    match &shape.geometry {
        Geometry::Rectangle(_) => {
            let neighbor = crate::layout_edit::cell_name_at(&session.layout, key.instance_path())
                .and_then(|cell| {
                    first_touching_neighbor(&session.layout, &cell, key.shape_index())
                });
            let text = match neighbor {
                Some(neighbor) => format!("rectangle selected \u{00b7} touching: shape {neighbor}"),
                None => "rectangle selected \u{00b7} no touching neighbor".to_string(),
            };
            (true, text)
        }
        geometry => (
            false,
            format!(
                "Stretch/chop/merge unavailable: {} shape is not a rectangle",
                crate::layout_edit::geometry_kind(geometry)
            ),
        ),
    }
}

/// Availability of the rotate/mirror actions for the layout selection:
/// whether they are enabled, and the status text explaining why not (no
/// editable layout, no instance occurrence selected, or a stale
/// selection). For a resolvable instance occurrence the text is its
/// current transform (`instance transform: R90`).
fn layout_instance_op_status(canvas: &LayoutCanvas) -> (bool, String) {
    let Some(session) = canvas.session.as_ref() else {
        return (false, "no editable layout is open".to_string());
    };
    let Some(LayoutSelection::Instance(path)) = canvas.selected.as_ref() else {
        return (
            false,
            "Rotate/mirror unavailable: no instance selected".to_string(),
        );
    };
    let Some(instance) = path.last() else {
        return (
            false,
            "Rotate/mirror unavailable: no instance selected".to_string(),
        );
    };
    let resolved = crate::layout_edit::cell_name_at(&session.layout, &path[..path.len() - 1])
        .and_then(|cell| instance_transform(&session.layout, &cell, instance));
    match resolved {
        Some(transform) => (
            true,
            format!("instance transform: {}", transform_name(transform)),
        ),
        None => (
            false,
            "Rotate/mirror unavailable: selected instance no longer exists".to_string(),
        ),
    }
}

/// Editing controls for the opened layout: add rectangle, move,
/// stretch/chop/merge the selected rectangle, rotate/mirror the selected
/// instance, remove.
///
/// The forms are real gpui-kit [`Input`] fields bound to the session's
/// [`InputState`]s; every button reads them and runs the corresponding
/// revision-checked workbench action.
fn layout_editor(canvas: &LayoutCanvas, cx: &mut Context<Workbench>) -> impl IntoElement {
    let section = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .p(gpui_kit::px(space.md))
        .border_b(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .child(section_header("Layout edit"));

    let Some(session) = canvas.session.as_ref() else {
        return section.child(
            Label::new("read-only")
                .id("inspector-layout-readonly")
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        );
    };
    let Some(form) = session.form.as_ref() else {
        return section;
    };
    let top = session.layout.top.clone();
    let (shape_ops_enabled, shape_ops_status) = layout_shape_op_status(canvas);
    let (instance_ops_enabled, instance_ops_status) = layout_instance_op_status(canvas);

    section
        .child(
            div()
                .flex()
                .flex_row()
                .gap(gpui_kit::px(space.xs))
                .child(
                    Button::new("undo-layout")
                        .label("Undo")
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.undo_layout();
                                cx.notify();
                            },
                        )),
                )
                .child(
                    Button::new("redo-layout")
                        .label("Redo")
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.redo_layout();
                                cx.notify();
                            },
                        )),
                ),
        )
        .child(
            Label::new(format!(
                "Draw: {} \u{00b7} snap {} dbu",
                canvas.draw_tool.label(),
                ds::draw::SNAP_DBU
            ))
            .id("draw-tool-status")
            .text_size(gpui_kit::px(type_.label))
            .text_color(ink(palette.muted)),
        )
        .child(field_row([text_field(
            "draw-path-width",
            "path width",
            &form.path_width,
        )]))
        .child(
            Label::new(format!(
                "path width empty = {} dbu \u{00b7} via {} dbu \u{00b7} layer/datatype empty = active layer",
                ds::draw::DEFAULT_PATH_WIDTH_DBU,
                ds::draw::VIA_SIZE_DBU
            ))
            .id("draw-defaults")
            .text_size(gpui_kit::px(type_.caption))
            .text_color(ink(palette.faint)),
        )
        .child(
            Label::new(format!("Add rectangle to {top}"))
                .id("add-rect-title")
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        )
        .child(field_row([
            text_field("add-rect-layer", "layer", &form.layer),
            text_field("add-rect-datatype", "datatype", &form.datatype),
        ]))
        .child(field_row([
            text_field("add-rect-x", "x", &form.x),
            text_field("add-rect-y", "y", &form.y),
        ]))
        .child(field_row([
            text_field("add-rect-w", "w", &form.width),
            text_field("add-rect-h", "h", &form.height),
        ]))
        .child(
            Button::new("add-rect-apply")
                .label("Add rectangle")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.apply_add_rect_form(window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(
            Label::new("Move selected")
                .id("move-selected-label")
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        )
        .child(field_row([
            text_field("move-dx", "dx", &form.dx),
            text_field("move-dy", "dy", &form.dy),
        ]))
        .child(
            Button::new("move-selected")
                .label("Move selected")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.apply_move_form(window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(
            Label::new(shape_ops_status)
                .id("shape-ops-status")
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(gpui_kit::px(space.xs))
                .child(
                    Label::new("Stretch")
                        .id("shape-ops-stretch-label")
                        .text_size(gpui_kit::px(type_.label))
                        .text_color(ink(palette.muted)),
                )
                .child(
                    Button::new("stretch-minus-x")
                        .label("-x")
                        .compact()
                        .tooltip("Stretch -x: left edge out by one grid step")
                        .disabled(!shape_ops_enabled)
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.stretch_selected_shape(
                                    StretchEdge::Left,
                                    -ds::draw::SNAP_DBU,
                                );
                                cx.notify();
                            },
                        )),
                )
                .child(
                    Button::new("stretch-plus-x")
                        .label("+x")
                        .compact()
                        .tooltip("Stretch +x: right edge out by one grid step")
                        .disabled(!shape_ops_enabled)
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.stretch_selected_shape(
                                    StretchEdge::Right,
                                    ds::draw::SNAP_DBU,
                                );
                                cx.notify();
                            },
                        )),
                )
                .child(
                    Button::new("stretch-minus-y")
                        .label("-y")
                        .compact()
                        .tooltip("Stretch -y: bottom edge out by one grid step")
                        .disabled(!shape_ops_enabled)
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.stretch_selected_shape(
                                    StretchEdge::Bottom,
                                    -ds::draw::SNAP_DBU,
                                );
                                cx.notify();
                            },
                        )),
                )
                .child(
                    Button::new("stretch-plus-y")
                        .label("+y")
                        .compact()
                        .tooltip("Stretch +y: top edge out by one grid step")
                        .disabled(!shape_ops_enabled)
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.stretch_selected_shape(
                                    StretchEdge::Top,
                                    ds::draw::SNAP_DBU,
                                );
                                cx.notify();
                            },
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(gpui_kit::px(space.xs))
                .child(
                    Label::new("Chop")
                        .id("shape-ops-chop-label")
                        .text_size(gpui_kit::px(type_.label))
                        .text_color(ink(palette.muted)),
                )
                .child(
                    Button::new("chop-vertical")
                        .label("Vertical")
                        .compact()
                        .tooltip("Chop vertically at the snapped centre")
                        .disabled(!shape_ops_enabled)
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.chop_selected_shape(ChopAxis::Vertical);
                                cx.notify();
                            },
                        )),
                )
                .child(
                    Button::new("chop-horizontal")
                        .label("Horizontal")
                        .compact()
                        .tooltip("Chop horizontally at the snapped centre")
                        .disabled(!shape_ops_enabled)
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.chop_selected_shape(ChopAxis::Horizontal);
                                cx.notify();
                            },
                        )),
                )
                .child(
                    Button::new("merge-selected-shape")
                        .label("Merge")
                        .compact()
                        .tooltip("Merge with first touching neighbor")
                        .disabled(!shape_ops_enabled)
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        let _ = this.merge_selected_shape();
                        cx.notify();
                    },
                )),
                )
        )
        .child(
            Button::new("remove-selected-shape")
                .label("Remove selected")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.remove_selected_shape();
                        cx.notify();
                    },
                )),
        )
        // Instance rotate/mirror sits last in the editor: putting it
        // above the controls above would push them down the inspector.
        .child(
            Label::new(instance_ops_status)
                .id("instance-transform-status")
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(gpui_kit::px(space.xs))
                .child(
                    Button::new("layout-instance-rotate")
                        .label("Rotate")
                        .compact()
                        .tooltip("Rotate selected instance 90 degrees counter-clockwise")
                        .disabled(!instance_ops_enabled)
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.rotate_selected_instance();
                                cx.notify();
                            },
                        )),
                )
                .child(
                    Button::new("layout-instance-mirror")
                        .label("Mirror")
                        .compact()
                        .tooltip("Toggle selected instance mirror (MX)")
                        .disabled(!instance_ops_enabled)
                        .on_click(cx.listener(
                            |this: &mut Workbench,
                             _: &ClickEvent,
                             _: &mut Window,
                             cx: &mut Context<Workbench>| {
                                let _ = this.mirror_selected_instance();
                                cx.notify();
                            },
                        )),
                ),
        )
}

/// Editing controls for the opened symbol: add/move/remove pin, add/remove
/// rectangle, and bind to the selected schematic instance.
///
/// The forms are real gpui-kit [`Input`] fields bound to the session's
/// [`InputState`]s; every button reads them and runs the corresponding
/// revision-checked workbench action.
fn symbol_editor(canvas: &SymbolCanvas, cx: &mut Context<Workbench>) -> impl IntoElement {
    let section = div()
        .flex()
        .flex_col()
        .gap(gpui_kit::px(space.xs))
        .p(gpui_kit::px(space.md))
        .border_b(gpui_kit::px(space.hairline))
        .border_color(ink(palette.border))
        .child(section_header("Symbol edit"));

    let Some(session) = canvas.session.as_ref() else {
        return section.child(
            Label::new("read-only")
                .id("inspector-symbol-readonly")
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        );
    };
    let Some(form) = session.form.as_ref() else {
        return section;
    };
    let selected_pin = match canvas.selected {
        Some(SymbolElement::Pin(index)) => session
            .symbol
            .pins()
            .get(index)
            .map(|pin| pin.name().to_string()),
        _ => None,
    };
    let selected_shape = match canvas.selected {
        Some(SymbolElement::Shape(index)) => Some(index),
        _ => None,
    };

    section
        .child(
            Button::new("symbol-bind")
                .label("Bind to selected instance")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.bind_symbol_to_selected_instance();
                        cx.notify();
                    },
                )),
        )
        .child(
            Label::new("Add pin")
                .id("add-symbol-pin-title")
                .text_size(gpui_kit::px(type_.label))
                .text_color(ink(palette.muted)),
        )
        .child(field_row([
            text_field("symbol-pin-name", "name", &form.pin_name),
            text_field("symbol-pin-direction", "direction", &form.pin_direction),
        ]))
        .child(field_row([
            text_field("symbol-pin-x", "x", &form.pin_x),
            text_field("symbol-pin-y", "y", &form.pin_y),
        ]))
        .child(
            Button::new("symbol-add-pin")
                .label("Add pin")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.apply_add_pin_form(window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(
            Label::new(match &selected_pin {
                Some(name) => format!("Move selected pin ({name})"),
                None => "Move selected pin".to_string(),
            })
            .id("move-symbol-pin-title")
            .text_size(gpui_kit::px(type_.label))
            .text_color(ink(palette.muted)),
        )
        .child(field_row([
            text_field("symbol-move-dx", "dx", &form.move_dx),
            text_field("symbol-move-dy", "dy", &form.move_dy),
        ]))
        .child(
            Button::new("symbol-move-pin")
                .label("Move pin")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.apply_move_symbol_pin_form(window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(
            Button::new("symbol-remove-pin")
                .label("Remove pin")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.remove_selected_symbol_pin();
                        cx.notify();
                    },
                )),
        )
        .child(
            Label::new(match selected_shape {
                Some(index) => format!("Add rectangle (shape {index} selected)"),
                None => "Add rectangle".to_string(),
            })
            .id("add-symbol-rect-title")
            .text_size(gpui_kit::px(type_.label))
            .text_color(ink(palette.muted)),
        )
        .child(field_row([
            text_field("symbol-rect-x1", "x1", &form.rect_x1),
            text_field("symbol-rect-y1", "y1", &form.rect_y1),
        ]))
        .child(field_row([
            text_field("symbol-rect-x2", "x2", &form.rect_x2),
            text_field("symbol-rect-y2", "y2", &form.rect_y2),
        ]))
        .child(
            Button::new("symbol-add-rect")
                .label("Add rectangle")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     window: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.apply_add_symbol_rect_form(window, cx);
                        cx.notify();
                    },
                )),
        )
        .child(
            Button::new("symbol-remove-shape")
                .label("Remove shape")
                .on_click(cx.listener(
                    |this: &mut Workbench,
                     _: &ClickEvent,
                     _: &mut Window,
                     cx: &mut Context<Workbench>| {
                        this.remove_selected_symbol_shape();
                        cx.notify();
                    },
                )),
        )
}

/// One horizontal group of equally sized form fields.
fn field_row(fields: impl IntoIterator<Item = impl IntoElement>) -> impl IntoElement {
    let mut row = div()
        .flex()
        .flex_row()
        .items_end()
        .gap(gpui_kit::px(space.sm));
    for field in fields {
        row = row.child(field);
    }
    row
}

/// One labelled text field bound to an input state.
fn text_field(
    id: &'static str,
    label: &'static str,
    state: &Entity<InputState>,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .flex_grow(1.0)
        .gap(gpui_kit::px(space.hairline))
        .child(
            Label::new(label)
                .id(format!("{id}-label"))
                .text_size(gpui_kit::px(type_.caption))
                .text_color(ink(palette.muted)),
        )
        .child(
            div()
                .h(gpui_kit::px(metrics.field_height))
                .child(Input::new(state).id(id).aria_label(label)),
        )
}

/// Compact fixed-point metric text with trailing zeros removed.
fn metric(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let mut text = format!("{value:.6}");
    while text.ends_with('0') {
        text.pop();
    }
    if text.ends_with('.') {
        text.pop();
    }
    if text == "-0" { "0".to_string() } else { text }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::project::{Project, Revision};
    use gpui_kit::test::TestWindowExt;
    use gpui_kit::{
        AppContext, Bounds, Point, TestAppContext, WindowBounds, WindowOptions, px, size,
    };

    #[test]
    fn headless_summary_matches_java_icstudio() {
        let none = Workbench::new(None, None);
        assert_eq!(none.headless_summary(), "ICStudio: no project opened");
    }

    fn fixture_snapshot() -> ProjectSnapshot {
        Project::restore(
            ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
            "demo",
            Revision(3),
            BTreeMap::new(),
        )
        .expect("restore fixture project")
        .with_library_added("analog")
        .expect("add library")
        .with_cell_added("analog", "inverter")
        .expect("add cell")
        .with_view_added("analog", "inverter", "schematic", "schematic")
        .expect("add view")
        .snapshot()
    }

    #[gpui_kit::test]
    fn renders_workbench_with_status(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(ds::window::COMPACT.0), px(ds::window::COMPACT.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None)),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let status = window.find("status");
            assert!(status.visible());
            assert_eq!(status.label(), Some("no project opened"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn renders_hierarchy_and_inspector_selection(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let snapshot = fixture_snapshot();
        let view_id = snapshot.libraries["analog"].cells["inverter"].views["schematic"].id;
        let expected_view_id = format!("id: {}", view_id.to_hex());

        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(ds::window::COMPACT.0), px(ds::window::COMPACT.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(Some(snapshot), None)),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            let library = window.find("hierarchy-library-analog");
            assert!(library.visible());
            assert_eq!(library.role(), Some(Role::TreeItem));
            assert_eq!(library.label(), Some("analog"));

            let cell = window.find("hierarchy-cell-analog/inverter");
            assert_eq!(cell.label(), Some("analog / inverter"));

            let view = window.find("hierarchy-view-analog/inverter/schematic");
            assert_eq!(view.label(), Some("analog / inverter / schematic"));
            assert_eq!(view.selected(), Some(false));

            window.click("hierarchy-view-analog/inverter/schematic", cx);

            let view = window.find("hierarchy-view-analog/inverter/schematic");
            assert_eq!(view.selected(), Some(true));

            assert_eq!(window.find("inspector-kind").value(), Some("kind: view"));
            assert_eq!(
                window.find("inspector-name").value(),
                Some("name: schematic")
            );
            assert_eq!(
                window.find("inspector-id").value(),
                Some(expected_view_id.as_str())
            );
            assert_eq!(
                window.find("inspector-project-name").value(),
                Some("name: demo")
            );
            assert_eq!(
                window.find("inspector-revision").value(),
                Some("revision: 3")
            );
            assert_eq!(
                window.find("inspector-schema").value(),
                Some("schemaVersion: 1")
            );
        })
        .unwrap();
    }

    /// Two instances sharing `out`/`gnd`, with a parameter on M1.
    fn fixture_schematic() -> icstudio_schematic::Schematic {
        use icstudio_schematic::{DeviceKind, Instance};

        let m1 = Instance::primitive(
            "M1",
            DeviceKind::Mosfet,
            vec!["vdd".into(), "out".into(), "in".into(), "gnd".into()],
            "nmos",
        )
        .expect("mosfet instance")
        .with_parameter("w", "1u")
        .expect("parameter");
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "10k",
        )
        .expect("resistor instance");
        icstudio_schematic::Schematic::new("amp")
            .expect("schematic")
            .with_instance(m1)
            .expect("add M1")
            .with_instance(r1)
            .expect("add R1")
    }

    #[gpui_kit::test]
    fn renders_schematic_canvas_and_selects_instance(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        // Wide enough for two instance boxes beside both panels.
                        size: size(px(ds::window::MEDIUM.0), px(ds::window::MEDIUM.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None).with_schematic(fixture_schematic())),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            let m1 = window.find("schematic-instance-M1");
            assert!(m1.visible());
            assert_eq!(m1.label(), Some("M1"));
            assert_eq!(m1.selected(), Some(false));
            let r1 = window.find("schematic-instance-R1");
            assert!(r1.visible());
            assert_eq!(
                window.find("schematic-instance-M1-title").value(),
                Some("M1")
            );
            assert_eq!(
                window.find("schematic-instance-R1-title").value(),
                Some("R1")
            );

            window.click("schematic-instance-M1", cx);

            assert_eq!(window.find("schematic-instance-M1").selected(), Some(true));
            assert_eq!(window.find("schematic-instance-R1").selected(), Some(false));
            assert_eq!(
                window.find("inspector-instance-name").value(),
                Some("name: M1")
            );
            assert_eq!(
                window.find("inspector-instance-master").value(),
                Some("master: primitive:mosfet")
            );
            assert_eq!(
                window.find("inspector-instance-model").value(),
                Some("model: nmos")
            );
            assert_eq!(
                window.find("inspector-instance-terminals").value(),
                Some("terminals: vdd, out, in, gnd")
            );
            assert_eq!(
                window.find("inspector-instance-parameters").value(),
                Some("parameters: w=1u")
            );
        })
        .unwrap();
    }

    fn fixture_results() -> icstudio_results::ResultSet {
        let manifest = icstudio_results::RunManifest {
            run_id: "run-wave".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 2,
            analysis: "transient".to_string(),
            input_hash: "wave".to_string(),
            solver: "icstudio-reference".to_string(),
            solver_version: "0.1.0".to_string(),
        };
        icstudio_results::ResultSet::new(
            manifest,
            [
                icstudio_results::Signal {
                    name: "v(in)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 1.0, 2.0, 3.0],
                    values: vec![0.0, 1.0, 0.5, 2.0],
                },
                icstudio_results::Signal {
                    name: "v(out)".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 1.0, 2.0, 3.0],
                    values: vec![1.0, 0.5, 0.25, 0.0],
                },
            ],
        )
        .expect("fixture results")
    }

    #[gpui_kit::test]
    fn renders_waveforms_toggles_visibility_and_inspects_stats(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        // Wide enough for the plot and the signal list.
                        size: size(px(ds::window::WIDE.0), px(ds::window::WIDE.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None).with_results(fixture_results())),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            // Both signals are listed, legended, and plotted.
            assert_eq!(window.find("waveform-signal-v(in)").value(), Some("v(in)"));
            assert_eq!(
                window.find("waveform-signal-v(out)").value(),
                Some("v(out)")
            );
            assert!(window.find("waveform-legend-v(in)").visible());
            assert!(window.try_find("waveform-segment-v(in)-0").is_some());
            assert!(window.try_find("waveform-segment-v(out)-0").is_some());
            assert_eq!(window.find("waveform-toggle-v(in)").checked(), Some(true));

            // Toggle v(in) off: its legend and segments disappear, but its
            // row stays so it can be enabled again.
            window.click("waveform-toggle-v(in)", cx);
            assert_eq!(window.find("waveform-toggle-v(in)").checked(), Some(false));
            assert!(window.try_find("waveform-legend-v(in)").is_none());
            assert!(window.try_find("waveform-segment-v(in)-0").is_none());
            assert!(window.try_find("waveform-segment-v(out)-0").is_some());
            assert!(window.find("waveform-signal-v(in)").visible());

            // Selecting v(out) shows its statistics in the inspector.
            window.click("waveform-select-v(out)", cx);
            assert_eq!(
                window.find("inspector-waveform-signal").value(),
                Some("signal: v(out)")
            );
            assert_eq!(
                window.find("inspector-waveform-min").value(),
                Some("min: 0")
            );
            assert_eq!(
                window.find("inspector-waveform-max").value(),
                Some("max: 1")
            );
            assert_eq!(
                window.find("inspector-waveform-rms").value(),
                Some("rms: 0.572822")
            );
            assert_eq!(
                window.find("inspector-waveform-samples").value(),
                Some("samples: 4")
            );
        })
        .unwrap();
    }

    fn waveform_manifest() -> icstudio_results::RunManifest {
        icstudio_results::RunManifest {
            run_id: "run-cursors".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 2,
            analysis: "transient".to_string(),
            input_hash: "cursors".to_string(),
            solver: "icstudio-reference".to_string(),
            solver_version: "0.1.0".to_string(),
        }
    }

    fn waveform_results(
        signals: impl IntoIterator<Item = icstudio_results::Signal>,
    ) -> icstudio_results::ResultSet {
        icstudio_results::ResultSet::new(waveform_manifest(), signals).expect("fixture results")
    }

    /// `v(in) = 10 * x` on samples 0..3, so readouts are exact decimals.
    fn linear_waveform_results() -> icstudio_results::ResultSet {
        waveform_results([icstudio_results::Signal {
            name: "v(in)".to_string(),
            unit: "V".to_string(),
            axis: vec![0.0, 1.0, 2.0, 3.0],
            values: vec![0.0, 10.0, 20.0, 30.0],
        }])
    }

    /// One sine period plus an RC step, both with analytic expectations.
    fn analytic_waveform_results() -> icstudio_results::ResultSet {
        let sine_samples = 201;
        let sine_axis: Vec<f64> = (0..sine_samples)
            .map(|index| 2.0 * std::f64::consts::PI * index as f64 / (sine_samples - 1) as f64)
            .collect();
        let mut sine_values: Vec<f64> = sine_axis.iter().map(|x| x.sin()).collect();
        // Pin the period boundaries so both mid-level crossings exist.
        sine_values[0] = 0.0;
        let last = sine_values.len() - 1;
        sine_values[last] = 0.0;
        let rc_samples = 501;
        let rc_axis: Vec<f64> = (0..rc_samples)
            .map(|index| 20.0 * index as f64 / (rc_samples - 1) as f64)
            .collect();
        let rc_values: Vec<f64> = rc_axis.iter().map(|t| 1.0 - (-t).exp()).collect();
        waveform_results([
            icstudio_results::Signal {
                name: "v(in)".to_string(),
                unit: "V".to_string(),
                axis: sine_axis,
                values: sine_values,
            },
            icstudio_results::Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: rc_axis,
                values: rc_values,
            },
        ])
    }

    /// Opens a wide window with a waveform-only workbench.
    fn open_waveform_window(
        cx: &mut TestAppContext,
        results: icstudio_results::ResultSet,
    ) -> (gpui_kit::AnyWindowHandle, Entity<Workbench>) {
        cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        // Wide enough for the plot and the inspector column.
                        size: size(px(ds::window::WIDE.0), px(ds::window::WIDE.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None).with_results(results)),
            )
            .expect("open test window")
        })
    }

    #[gpui_kit::test]
    fn waveform_arrows_move_shared_cursors_together_and_independently_when_unlinked(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, linear_waveform_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // Shared cursors start at the middle of the X range.
            assert_eq!(window.find("waveform-cursor-a-x").value(), Some("A 1.5"));
            assert_eq!(window.find("waveform-cursor-b-x").value(), Some("B 1.5"));

            window.click("waveform-cursor-active-a", cx);
            window.press("right", cx);
            assert_eq!(window.find("waveform-cursor-a-x").value(), Some("A 2"));
            assert_eq!(window.find("waveform-cursor-b-x").value(), Some("B 2"));

            // Unlink: only the active cursor moves now.
            window.click("waveform-cursor-link", cx);
            window.press("right", cx);
            assert_eq!(window.find("waveform-cursor-a-x").value(), Some("A 3"));
            assert_eq!(window.find("waveform-cursor-b-x").value(), Some("B 2"));

            // The inspector readout follows: v = 10*x at A=3, B=2.
            let row = window
                .find("waveform-readout-v(in)")
                .value()
                .expect("readout row")
                .to_string();
            assert!(row.contains("A 30"), "{row}");
            assert!(row.contains("B 20"), "{row}");
            assert!(row.contains("\u{0394} -10"), "{row}");
            // Slope is delta / (B - A) = -10 / -1, positive on a rising ramp.
            assert!(row.contains("slope 10"), "{row}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn waveform_snap_and_free_change_the_readout(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, linear_waveform_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // Engineering x = 1.5: snap rounds to the nearest sample, and a
            // tie picks the lower index (1).
            window.click_at("waveform-plot", point(px(260.0), px(160.0)), cx);
            assert_eq!(window.find("waveform-cursor-a-x").value(), Some("A 1"));
            let row = window
                .find("waveform-readout-v(in)")
                .value()
                .expect("readout row")
                .to_string();
            assert!(row.contains("A 10"), "{row}");

            // Free placement keeps the pointer X and interpolates the value.
            window.click("waveform-cursor-snap", cx);
            window.click_at("waveform-plot", point(px(260.0), px(160.0)), cx);
            assert_eq!(window.find("waveform-cursor-a-x").value(), Some("A 1.5"));
            let row = window
                .find("waveform-readout-v(in)")
                .value()
                .expect("readout row")
                .to_string();
            assert!(row.contains("A 15*"), "interpolated value marked: {row}");

            // Dragging the plot tracks the pointer to the release position.
            let bounds = window.find("waveform-plot").bounds();
            let from = point(bounds.origin.x + px(100.0), bounds.origin.y + px(160.0));
            let to = point(bounds.origin.x + px(300.0), bounds.origin.y + px(160.0));
            window.drag(from, to, cx);
            let label = window
                .find("waveform-cursor-a-x")
                .value()
                .expect("cursor label")
                .to_string();
            assert!(label.starts_with("A 1.73"), "{label}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn waveform_exact_x_entry_positions_the_cursor(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, linear_waveform_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // Unlink and target B so only B moves.
            window.click("waveform-cursor-link", cx);
            window.click("waveform-cursor-active-b", cx);
            window.click("waveform-x-input", cx);
            window.input("2.25", cx);
            window.click("waveform-x-apply", cx);
            assert_eq!(window.find("waveform-cursor-a-x").value(), Some("A 1.5"));
            assert_eq!(window.find("waveform-cursor-b-x").value(), Some("B 2.25"));

            // A non-numeric entry is rejected visibly and moves nothing.
            window.click("waveform-x-input", cx);
            window.input("abc", cx);
            window.click("waveform-x-apply", cx);
            assert!(window.find("waveform-error").visible());
            assert_eq!(window.find("waveform-cursor-b-x").value(), Some("B 2.25"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn waveform_template_previews_match_analytic_values(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, analytic_waveform_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let value = |window: &Window| {
                window
                    .find("waveform-measure-value")
                    .value()
                    .expect("preview value")
                    .to_string()
            };

            // max of sin over one period: the pi/2 sample is exact.
            window.click("waveform-template-max", cx);
            assert_eq!(value(window), "max = 1 V");
            // peak-to-peak is exactly 2.
            window.click("waveform-template-pp", cx);
            assert_eq!(value(window), "pp = 2 V");
            // frequency of one period: f = 1/(2*pi).
            window.click("waveform-template-frequency", cx);
            assert!(value(window).contains("0.159155"), "{}", value(window));

            // Rise time of the RC step: ln(9) = 2.1972.
            window.click("waveform-select-v(out)", cx);
            window.click("waveform-template-rise_time", cx);
            let rise = value(window);
            assert!(rise.contains("2.197"), "{rise}");
            let provenance = window
                .find("waveform-measure-provenance")
                .value()
                .expect("provenance")
                .to_string();
            assert!(
                provenance.starts_with("rise_time \u{00b7} v(out)"),
                "{provenance}"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn waveform_strips_and_log_modes_update_plot_and_keep_measurements(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, fixture_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            // Defaults: overlay + linear, no strip decorations, raw max.
            assert_eq!(
                window.find("waveform-layout-overlay").selected(),
                Some(true)
            );
            assert_eq!(
                window.find("waveform-layout-strips").selected(),
                Some(false)
            );
            assert_eq!(window.find("waveform-scale-linear").selected(), Some(true));
            assert_eq!(window.find("waveform-scale-db").selected(), Some(false));
            assert!(window.try_find("waveform-strip-separator-0").is_none());
            assert!(window.try_find("waveform-strip-v(in)-max").is_none());
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 2 V")
            );
            let cursor_before = window
                .find("waveform-cursor-a-x")
                .value()
                .expect("cursor label")
                .to_string();
            let overlay_in = window.find("waveform-segment-v(in)-0").bounds();
            let overlay_out = window.find("waveform-segment-v(out)-0").bounds();

            // Strips: separators and per-strip min/max labels appear, the
            // first signal moves to the top band, the second drops to its
            // own lower band, and measurements/cursors are unchanged.
            window.click("waveform-layout-strips", cx);
            assert_eq!(
                window.find("waveform-layout-overlay").selected(),
                Some(false)
            );
            assert_eq!(window.find("waveform-layout-strips").selected(), Some(true));
            assert!(window.try_find("waveform-strip-separator-0").is_some());
            assert_eq!(
                window.find("waveform-strip-v(in)-max").value(),
                Some("v(in) max 2 V")
            );
            assert_eq!(
                window.find("waveform-strip-v(in)-min").value(),
                Some("v(in) min 0 V")
            );
            assert_eq!(
                window.find("waveform-strip-v(out)-max").value(),
                Some("v(out) max 1 V")
            );
            assert_eq!(
                window.find("waveform-strip-v(out)-min").value(),
                Some("v(out) min 0 V")
            );
            let strips_in = window.find("waveform-segment-v(in)-0").bounds();
            let strips_out = window.find("waveform-segment-v(out)-0").bounds();
            assert!(
                strips_in.origin.y < overlay_in.origin.y,
                "top strip paints above the overlay trace"
            );
            assert!(
                strips_out.origin.y > overlay_out.origin.y,
                "second strip paints below its overlay trace"
            );
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 2 V")
            );
            assert_eq!(
                window.find("waveform-cursor-a-x").value(),
                Some(cursor_before.as_str())
            );

            // Log (dB): axis labels become the -80..0 dB span and the
            // painted points move, still measuring raw data.
            window.click("waveform-scale-db", cx);
            assert_eq!(window.find("waveform-scale-linear").selected(), Some(false));
            assert_eq!(window.find("waveform-scale-db").selected(), Some(true));
            assert_eq!(
                window.find("waveform-strip-v(in)-max").value(),
                Some("v(in) max 0 dB")
            );
            assert_eq!(
                window.find("waveform-strip-v(in)-min").value(),
                Some("v(in) min -80 dB")
            );
            assert_eq!(
                window.find("waveform-strip-v(out)-max").value(),
                Some("v(out) max 0 dB")
            );
            assert_eq!(
                window.find("waveform-strip-v(out)-min").value(),
                Some("v(out) min -80 dB")
            );
            let log_in = window.find("waveform-segment-v(in)-0").bounds();
            assert!(
                log_in.origin.y < strips_in.origin.y,
                "the 0 -> -6 dB segment rises in log scale"
            );
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 2 V")
            );
            assert_eq!(
                window.find("waveform-cursor-a-x").value(),
                Some(cursor_before.as_str())
            );

            // Back to overlay + linear: decorations gone, points restored.
            window.click("waveform-layout-overlay", cx);
            window.click("waveform-scale-linear", cx);
            assert_eq!(
                window.find("waveform-layout-overlay").selected(),
                Some(true)
            );
            assert_eq!(window.find("waveform-scale-linear").selected(), Some(true));
            assert!(window.try_find("waveform-strip-separator-0").is_none());
            assert!(window.try_find("waveform-strip-v(in)-max").is_none());
            let restored_in = window.find("waveform-segment-v(in)-0").bounds();
            assert_eq!(restored_in.origin, overlay_in.origin);
            assert_eq!(restored_in.size, overlay_in.size);
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 2 V")
            );
        })
        .unwrap();
    }

    /// Three sine periods with pinned zero endpoints, so the eye fold has
    /// three complete cycles to paint.
    fn eye_waveform_results() -> icstudio_results::ResultSet {
        let samples = 241;
        let axis: Vec<f64> = (0..samples)
            .map(|index| 6.0 * std::f64::consts::PI * index as f64 / (samples - 1) as f64)
            .collect();
        let mut values: Vec<f64> = axis.iter().map(|x| x.sin()).collect();
        values[0] = 0.0;
        let last = values.len() - 1;
        values[last] = 0.0;
        waveform_results([icstudio_results::Signal {
            name: "v(in)".to_string(),
            unit: "V".to_string(),
            axis,
            values,
        }])
    }

    #[gpui_kit::test]
    fn waveform_eye_toggle_paints_folded_periods_and_restores_overlay(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, eye_waveform_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("waveform-eye").selected(), Some(false));
            assert!(window.find("waveform-cursor-a-x").value().is_some());
            let overlay = window.find("waveform-segment-v(in)-0").bounds();

            // Eye on: folded per-period segments replace the overlay trace,
            // later periods are separate series, and the cursors are hidden.
            window.click("waveform-eye", cx);
            assert_eq!(window.find("waveform-eye").selected(), Some(true));
            assert!(window.try_find("waveform-segment-v(in)-0").is_none());
            assert!(window.try_find("waveform-eye-segment-v(in)-0-0").is_some());
            assert!(window.try_find("waveform-eye-join-v(in)-0-0").is_some());
            assert!(window.try_find("waveform-eye-segment-v(in)-1-0").is_some());
            assert!(window.try_find("waveform-cursor-a").is_none());
            assert!(window.try_find("waveform-cursor-a-x").is_none());
            assert_eq!(
                window.find("waveform-cursor-eye-label").value(),
                Some("Eye: cursors hidden")
            );

            // Eye off: the previous overlay (and cursors) return exactly.
            window.click("waveform-eye", cx);
            assert_eq!(window.find("waveform-eye").selected(), Some(false));
            assert!(window.try_find("waveform-eye-segment-v(in)-0-0").is_none());
            let restored = window.find("waveform-segment-v(in)-0").bounds();
            assert_eq!(restored.origin, overlay.origin);
            assert_eq!(restored.size, overlay.size);
            assert!(window.find("waveform-cursor-a-x").value().is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn waveform_eye_error_keeps_the_previous_view(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        // fixture_results: v(in) crosses its mid level rising only twice,
        // so it cannot form an eye diagram.
        let (window, _content) = open_waveform_window(cx, fixture_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let overlay = window.find("waveform-segment-v(in)-0").bounds();

            window.click("waveform-eye", cx);
            assert_eq!(window.find("waveform-eye").selected(), Some(false));
            let error = window
                .find("waveform-error")
                .value()
                .expect("eye error label")
                .to_string();
            assert!(error.starts_with("error: signal 'v(in)'"), "{error}");
            assert!(error.contains("at least 2 periods"), "{error}");
            assert!(window.try_find("waveform-eye-segment-v(in)-0-0").is_none());
            assert!(window.find("waveform-cursor-a-x").value().is_some());
            // Same overlay segment (size), still in overlay+linear; the
            // origin may shift a few px because the error banner grows the
            // panel, which is exactly the visible error reporting required.
            let kept = window.find("waveform-segment-v(in)-0").bounds();
            assert_eq!(kept.size, overlay.size);
            assert_eq!(
                window.find("waveform-layout-overlay").selected(),
                Some(true)
            );
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 2 V")
            );
        })
        .unwrap();
    }

    /// `v(out)` holds 50 samples at the mid value 0.5, 10 at each extreme
    /// (0 and 1), and 5 at each quarter value (0.25, 0.75): with the
    /// default 9 bins over [0, 1] the middle bin towers over the empty
    /// neighbouring bins and the two edge bins stand equally tall.
    fn histogram_waveform_results() -> icstudio_results::ResultSet {
        let mut out_values = vec![0.5_f64; 50];
        out_values.extend(vec![0.0; 10]);
        out_values.extend(vec![1.0; 10]);
        out_values.extend(vec![0.25; 5]);
        out_values.extend(vec![0.75; 5]);
        let out_axis: Vec<f64> = (0..out_values.len()).map(|index| index as f64).collect();
        waveform_results([
            icstudio_results::Signal {
                name: "v(in)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0, 2.0, 3.0],
                values: vec![0.0, 1.0, 0.0, 1.0],
            },
            icstudio_results::Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: out_axis,
                values: out_values,
            },
        ])
    }

    #[gpui_kit::test]
    fn waveform_histogram_toggle_paints_bars_with_expected_ordering_and_restores_trace(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, histogram_waveform_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("waveform-histogram").selected(), Some(false));
            assert!(window.find("waveform-cursor-a-x").value().is_some());

            // Select v(out): its histogram is the one painted.
            window.click("waveform-select-v(out)", cx);
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 1 V")
            );
            let overlay = window.find("waveform-segment-v(out)-0").bounds();

            // Histogram on: bars replace the traces, the cursors are
            // hidden, and measurements still compute on the raw samples.
            window.click("waveform-histogram", cx);
            assert_eq!(window.find("waveform-histogram").selected(), Some(true));
            assert!(window.try_find("waveform-segment-v(out)-0").is_none());
            assert!(window.try_find("waveform-segment-v(in)-0").is_none());
            assert!(window.try_find("waveform-cursor-a").is_none());
            assert!(window.try_find("waveform-cursor-a-x").is_none());
            assert_eq!(
                window.find("waveform-cursor-histogram-label").value(),
                Some("Histogram: cursors hidden")
            );
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 1 V")
            );

            // Height ordering follows the counts (50 mid, 10 at each edge,
            // 0 in the neighbouring bins), and the axis labels name the
            // value range and the maximum count.
            let middle = window.find("waveform-histogram-bar-v(out)-4").bounds();
            let edge_lo = window.find("waveform-histogram-bar-v(out)-0").bounds();
            let edge_hi = window.find("waveform-histogram-bar-v(out)-8").bounds();
            let empty = window.find("waveform-histogram-bar-v(out)-1").bounds();
            assert!(
                middle.size.height > edge_lo.size.height,
                "middle bin towers over the edge bins"
            );
            assert_eq!(edge_lo.size.height, edge_hi.size.height);
            assert!(
                edge_lo.size.height > empty.size.height,
                "edge bins stand above the empty bins"
            );
            assert_eq!(
                window.find("waveform-histogram-min-v(out)").value(),
                Some("v(out) min 0 V")
            );
            assert_eq!(
                window.find("waveform-histogram-max-v(out)").value(),
                Some("v(out) max 1 V")
            );
            assert_eq!(
                window.find("waveform-histogram-count-max-v(out)").value(),
                Some("v(out) max count 50")
            );

            // Histogram off: the previous overlay trace returns exactly.
            window.click("waveform-histogram", cx);
            assert_eq!(window.find("waveform-histogram").selected(), Some(false));
            assert!(window.try_find("waveform-histogram-bar-v(out)-4").is_none());
            let restored = window.find("waveform-segment-v(out)-0").bounds();
            assert_eq!(restored.origin, overlay.origin);
            assert_eq!(restored.size, overlay.size);
            assert!(window.find("waveform-cursor-a-x").value().is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn waveform_histogram_of_a_sine_shows_the_bimodal_edge_peaks(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, eye_waveform_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.click("waveform-histogram", cx);
            assert_eq!(window.find("waveform-histogram").selected(), Some(true));

            // 241 sine samples over [-1, 1] with the default 16 bins: the
            // arcsine density peaks at both edges, so the first and last
            // bars stand well above the middle bins around zero.
            let edge_lo = window.find("waveform-histogram-bar-v(in)-0").bounds();
            let edge_hi = window.find("waveform-histogram-bar-v(in)-15").bounds();
            let middle_lo = window.find("waveform-histogram-bar-v(in)-7").bounds();
            let middle_hi = window.find("waveform-histogram-bar-v(in)-8").bounds();
            assert!(
                edge_lo.size.height > middle_lo.size.height,
                "low edge peak above the middle bins"
            );
            assert!(
                edge_lo.size.height > middle_hi.size.height,
                "low edge peak above the middle bins"
            );
            assert!(
                edge_hi.size.height > middle_lo.size.height,
                "high edge peak above the middle bins"
            );
            assert!(
                edge_hi.size.height > middle_hi.size.height,
                "high edge peak above the middle bins"
            );
            assert_eq!(
                window.find("waveform-histogram-min-v(in)").value(),
                Some("v(in) min -1 V")
            );
            assert_eq!(
                window.find("waveform-histogram-max-v(in)").value(),
                Some("v(in) max 1 V")
            );
            let count_label = window
                .find("waveform-histogram-count-max-v(in)")
                .value()
                .expect("count label")
                .to_string();
            assert!(count_label.starts_with("v(in) max count "), "{count_label}");

            // Toggling back restores the sine trace.
            window.click("waveform-histogram", cx);
            assert_eq!(window.find("waveform-histogram").selected(), Some(false));
            assert!(window.try_find("waveform-histogram-bar-v(in)-0").is_none());
            assert!(window.find("waveform-segment-v(in)-0").visible());
        })
        .unwrap();
    }

    /// A complete `s11` pair (matched, open, short, and purely reactive
    /// samples) plus an unrelated trace sharing the frequency axis.
    fn smith_waveform_results() -> icstudio_results::ResultSet {
        let axis = vec![1.0e9, 2.0e9, 3.0e9, 4.0e9];
        waveform_results([
            icstudio_results::Signal {
                name: "s11.re".to_string(),
                unit: "1".to_string(),
                axis: axis.clone(),
                values: vec![0.0, 1.0, -1.0, 0.0],
            },
            icstudio_results::Signal {
                name: "s11.im".to_string(),
                unit: "1".to_string(),
                axis: axis.clone(),
                values: vec![0.0, 0.0, 0.0, 1.0],
            },
            icstudio_results::Signal {
                name: "v(in)".to_string(),
                unit: "V".to_string(),
                axis,
                values: vec![0.0, 1.0, 2.0, 3.0],
            },
        ])
    }

    #[gpui_kit::test]
    fn waveform_smith_toggle_paints_grid_and_markers_and_restores_trace(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, smith_waveform_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("waveform-smith").selected(), Some(false));
            assert!(window.find("waveform-cursor-a-x").value().is_some());
            let overlay = window.find("waveform-segment-v(in)-0").bounds();

            // Smith on: grid polylines and the pair's markers replace the
            // traces, and the cursors are hidden.
            window.click("waveform-smith", cx);
            assert_eq!(window.find("waveform-smith").selected(), Some(true));
            assert!(window.try_find("waveform-segment-v(in)-0").is_none());
            assert!(window.try_find("waveform-smith-unit-0").is_some());
            assert!(window.try_find("waveform-smith-unit-join-0").is_some());
            // r = 1 is the second resistance circle (index 1).
            assert!(window.try_find("waveform-smith-circle-1-0").is_some());
            assert!(window.try_find("waveform-smith-arc-0-0").is_some());
            assert!(window.try_find("waveform-smith-segment-s11-0").is_some());
            assert!(
                window
                    .try_find("waveform-smith-segment-s11-join-0")
                    .is_some()
            );
            assert!(window.try_find("waveform-cursor-a").is_none());
            assert!(window.try_find("waveform-cursor-a-x").is_none());
            assert_eq!(
                window.find("waveform-cursor-smith-label").value(),
                Some("Smith: cursors hidden")
            );

            // Marker geometry follows Γ in the disk: the matched load at
            // the center, the open at the right edge, the short at the
            // left edge, and Im Γ = 1 above the center.
            let matched = window.find("waveform-smith-marker-s11-0").bounds();
            let open = window.find("waveform-smith-marker-s11-1").bounds();
            let short = window.find("waveform-smith-marker-s11-2").bounds();
            let reactive = window.find("waveform-smith-marker-s11-3").bounds();
            assert!(
                f32::from(open.origin.x) > f32::from(matched.origin.x) + 100.0,
                "open sits right of center: {open:?} vs {matched:?}"
            );
            assert!(
                f32::from(short.origin.x) < f32::from(matched.origin.x) - 100.0,
                "short sits left of center: {short:?} vs {matched:?}"
            );
            assert!(
                f32::from(reactive.origin.y) < f32::from(matched.origin.y) - 100.0,
                "reactive sample sits above center: {reactive:?} vs {matched:?}"
            );
            assert_eq!(open.origin.y, matched.origin.y);
            assert_eq!(short.origin.y, matched.origin.y);

            // Smith off: the previous overlay (and cursors) return exactly.
            window.click("waveform-smith", cx);
            assert_eq!(window.find("waveform-smith").selected(), Some(false));
            assert!(window.try_find("waveform-smith-unit-0").is_none());
            assert!(window.try_find("waveform-smith-marker-s11-0").is_none());
            let restored = window.find("waveform-segment-v(in)-0").bounds();
            assert_eq!(restored.origin, overlay.origin);
            assert_eq!(restored.size, overlay.size);
            assert!(window.find("waveform-cursor-a-x").value().is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn waveform_smith_without_a_pair_shows_the_error_and_keeps_the_view(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        // fixture_results has no `<base>.re`/`<base>.im` pair at all.
        let (window, _content) = open_waveform_window(cx, fixture_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let overlay = window.find("waveform-segment-v(in)-0").bounds();

            window.click("waveform-smith", cx);
            assert_eq!(window.find("waveform-smith").selected(), Some(false));
            let error = window
                .find("waveform-error")
                .value()
                .expect("smith error label")
                .to_string();
            assert!(
                error.starts_with("error: no complete Smith pair"),
                "{error}"
            );
            assert!(window.try_find("waveform-smith-unit-0").is_none());
            assert!(window.try_find("waveform-smith-marker-s11-0").is_none());
            assert!(window.find("waveform-cursor-a-x").value().is_some());
            // Same overlay segment (size), still in overlay+linear; the
            // origin may shift a few px because the error banner grows
            // the panel, exactly as in the eye error case.
            let kept = window.find("waveform-segment-v(in)-0").bounds();
            assert_eq!(kept.size, overlay.size);
            assert_eq!(
                window.find("waveform-layout-overlay").selected(),
                Some(true)
            );
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 2 V")
            );
        })
        .unwrap();
    }

    // --- VCD import into the waveform view ---

    /// `top.clk` toggles 0/1/0; `top.q` is 0/0/x (NaN) over t = 0/10/20.
    fn vcd_fixture_text() -> &'static str {
        "$timescale 1ns $end\n\
         $scope module top $end\n\
         $var wire 1 ! clk $end\n\
         $var wire 1 \" q $end\n\
         $upscope $end\n\
         $enddefinitions $end\n\
         #0\n0!\n0\"\n#10\n1!\n#20\n0!\nx\"\n"
    }

    fn write_vcd_file(root: &Path, name: &str, text: &str) -> PathBuf {
        let path = root.join(name);
        std::fs::write(&path, text).expect("write VCD fixture");
        path
    }

    #[test]
    fn open_vcd_imports_signals_measurement_and_persists_when_project_open() {
        let root = TempRoot::new();
        let path = write_vcd_file(root.path(), "top.vcd", vcd_fixture_text());
        let mut workbench = Workbench::new(None, Some(root.path().to_path_buf()));

        workbench.open_vcd(&path).expect("import VCD");

        assert_eq!(workbench.waveform_error, None);
        let view = workbench.waveform.as_ref().expect("waveform view");
        assert_eq!(view.signals(), ["top.clk", "top.q"]);
        assert_eq!(view.signal("top.clk").expect("clk").values, [0.0, 1.0, 0.0]);
        let q = &view.signal("top.q").expect("q").values;
        assert_eq!(q[0], 0.0);
        assert_eq!(q[1], 0.0);
        assert!(q[2].is_nan(), "x maps to NaN: {q:?}");
        // Cursors span the imported axis and start shared at its middle.
        assert_eq!(view.x_range(), Some((0.0, 20.0)));
        assert_eq!(view.cursor_x(CursorId::A), 10.0);
        assert!(!view.cursor_readout().is_empty());
        // Measurements evaluate over the imported signals.
        let preview = crate::waveform_measure::preview(
            view,
            crate::waveform_measure::MeasurementTemplate::Max,
        );
        assert_eq!(preview.signal, "top.clk");
        assert_eq!(preview.value, Some(1.0));
        assert_eq!(preview.unit, "logic");
        assert_eq!(preview.error, None);

        // A project root is open, so the import auto-persisted under
        // .icstudio/results/<runId>/ through the result store.
        let stored =
            icstudio_results::ResultStore::open(&root.path().join(".icstudio/results/vcd-import"))
                .expect("persisted VCD import");
        assert_eq!(stored.manifest().run_id, "vcd-import");
        assert_eq!(stored.signals()["top.clk"].values, [0.0, 1.0, 0.0]);
        assert!(stored.signals()["top.q"].values[2].is_nan());
    }

    #[test]
    fn open_vcd_errors_keep_the_previous_view() {
        let mut workbench = Workbench::new(None, None).with_results(fixture_results());
        let signal_names = |workbench: &Workbench| -> Vec<String> {
            workbench
                .waveform
                .as_ref()
                .expect("waveform view")
                .signals()
                .iter()
                .map(|name| name.to_string())
                .collect()
        };
        let before = signal_names(&workbench);
        assert_eq!(before.join(","), "v(in),v(out)");

        let root = TempRoot::new();
        let bad = write_vcd_file(
            root.path(),
            "bad.vcd",
            "$frobnicate x $end\n$enddefinitions $end\n",
        );
        let error = workbench.open_vcd(&bad).unwrap_err();
        assert!(error.contains("unknown VCD section"), "{error}");
        assert_eq!(workbench.waveform_error.as_deref(), Some(error.as_str()));
        assert_eq!(signal_names(&workbench), before);

        let missing = root.path().join("missing.vcd");
        let error = workbench.open_vcd(&missing).unwrap_err();
        assert!(error.contains("cannot read VCD"), "{error}");
        assert!(error.contains("missing.vcd"), "{error}");
        assert_eq!(signal_names(&workbench), before);

        let error = workbench.open_vcd(Path::new("")).unwrap_err();
        assert!(error.contains("empty"), "{error}");
        assert_eq!(signal_names(&workbench), before);
    }

    /// Sine-like sweep (midpoint 0) plus a square wave (midpoint 0.5).
    fn sine_square_results() -> icstudio_results::ResultSet {
        let manifest = icstudio_results::RunManifest {
            run_id: "run-export".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 2,
            analysis: "transient".to_string(),
            input_hash: "wave".to_string(),
            solver: "icstudio-reference".to_string(),
            solver_version: "0.1.0".to_string(),
        };
        icstudio_results::ResultSet::new(
            manifest,
            [
                icstudio_results::Signal {
                    name: "sin".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0],
                    values: vec![-1.0, -0.25, 0.25, 1.0],
                },
                icstudio_results::Signal {
                    name: "clk".to_string(),
                    unit: "V".to_string(),
                    axis: vec![0.0, 10.0, 20.0, 30.0],
                    values: vec![0.0, 0.0, 1.0, 1.0],
                },
            ],
        )
        .expect("sine/square fixture")
    }

    fn exported_at(set: &icstudio_results::ResultSet, name: &str, time: f64) -> f64 {
        let signal = &set.signals()[name];
        let index = signal
            .axis
            .iter()
            .position(|candidate| *candidate == time)
            .unwrap_or_else(|| panic!("no sample at {time} for {name}"));
        signal.values[index]
    }

    #[test]
    fn export_vcd_writes_logic_values_and_confirms_path_and_count() {
        let root = TempRoot::new();
        let mut workbench = Workbench::new(None, None).with_results(sine_square_results());
        let path = root.path().join("waves").join("out.vcd");

        let confirmation = workbench.export_vcd(&path, None).expect("export VCD");
        assert!(
            confirmation.contains(&path.display().to_string()),
            "{confirmation}"
        );
        assert!(confirmation.contains("2 signals"), "{confirmation}");
        assert_eq!(
            workbench.waveform_export_confirmation.as_deref(),
            Some(confirmation.as_str())
        );
        assert_eq!(workbench.waveform_export_error, None);

        // Re-import: nets sit under the writer's `top` scope and hold the
        // digitized values at the original axis times.
        let text = std::fs::read_to_string(&path).expect("written VCD");
        let imported = icstudio_results::read_vcd(&text).expect("exported VCD parses");
        assert_eq!(exported_at(&imported, "top.sin", 0.0), 0.0);
        assert_eq!(exported_at(&imported, "top.sin", 10.0), 0.0);
        assert_eq!(exported_at(&imported, "top.sin", 20.0), 1.0);
        assert_eq!(exported_at(&imported, "top.sin", 30.0), 1.0);
        assert_eq!(exported_at(&imported, "top.clk", 0.0), 0.0);
        assert_eq!(exported_at(&imported, "top.clk", 10.0), 0.0);
        assert_eq!(exported_at(&imported, "top.clk", 20.0), 1.0);
        assert_eq!(exported_at(&imported, "top.clk", 30.0), 1.0);

        // A threshold override digitizes the 0.25 sine sample low instead.
        let threshold_path = root.path().join("threshold.vcd");
        workbench
            .export_vcd(&threshold_path, Some(0.75))
            .expect("export with threshold");
        let text = std::fs::read_to_string(&threshold_path).expect("written VCD");
        let imported = icstudio_results::read_vcd(&text).expect("exported VCD parses");
        assert_eq!(exported_at(&imported, "top.sin", 20.0), 0.0);
        assert_eq!(exported_at(&imported, "top.sin", 30.0), 1.0);
    }

    #[test]
    fn export_vcd_errors_keep_the_previous_view() {
        let root = TempRoot::new();
        let mut workbench = Workbench::new(None, None).with_results(sine_square_results());
        let names = |workbench: &Workbench| -> Vec<String> {
            workbench
                .waveform
                .as_ref()
                .expect("waveform view")
                .signals()
                .iter()
                .map(|name| name.to_string())
                .collect()
        };
        let before = names(&workbench);
        assert_eq!(before, ["clk", "sin"]);

        // A path under a regular file cannot be created or written.
        let blocker = root.path().join("blocker");
        std::fs::write(&blocker, "not a directory").expect("write blocker file");
        let bad = blocker.join("out.vcd");
        let error = workbench.export_vcd(&bad, None).unwrap_err();
        assert!(error.contains("cannot export VCD"), "{error}");
        assert!(error.contains("out.vcd"), "{error}");
        assert_eq!(
            workbench.waveform_export_error.as_deref(),
            Some(error.as_str())
        );
        assert_eq!(workbench.waveform_export_confirmation, None);
        assert_eq!(names(&workbench), before);

        let error = workbench.export_vcd(Path::new(""), None).unwrap_err();
        assert!(error.contains("empty"), "{error}");
        assert_eq!(names(&workbench), before);

        let error = workbench
            .export_vcd(&root.path().join("x.vcd"), Some(f64::NAN))
            .unwrap_err();
        assert!(error.contains("finite"), "{error}");
        assert_eq!(names(&workbench), before);

        // No results loaded at all.
        let mut empty = Workbench::new(None, None);
        let error = empty
            .export_vcd(&root.path().join("x.vcd"), None)
            .unwrap_err();
        assert!(error.contains("no waveform results"), "{error}");
        assert!(empty.waveform.is_none());
    }

    #[test]
    fn export_csv_and_png_write_files_and_confirm_paths() {
        let root = TempRoot::new();
        let mut workbench = Workbench::new(None, None).with_results(sine_square_results());

        let csv_path = root.path().join("waves").join("out.csv");
        let confirmation = workbench.export_csv(&csv_path).expect("export CSV");
        assert!(
            confirmation.contains(&csv_path.display().to_string()),
            "{confirmation}"
        );
        assert!(confirmation.contains("2 signals"), "{confirmation}");
        assert_eq!(
            workbench.waveform_csv_export_confirmation.as_deref(),
            Some(confirmation.as_str())
        );
        assert_eq!(workbench.waveform_csv_export_error, None);
        let text = std::fs::read_to_string(&csv_path).expect("written CSV");
        assert_eq!(
            text,
            "axis,clk,sin\n0,0,-1\n10,0,-0.25\n20,1,0.25\n30,1,1\n"
        );

        let png_path = root.path().join("waves").join("out.png");
        let confirmation = workbench.export_png(&png_path).expect("export PNG");
        assert!(
            confirmation.contains(&png_path.display().to_string()),
            "{confirmation}"
        );
        assert!(confirmation.contains("2 signals"), "{confirmation}");
        assert_eq!(
            workbench.waveform_png_export_confirmation.as_deref(),
            Some(confirmation.as_str())
        );
        assert_eq!(workbench.waveform_png_export_error, None);
        let bytes = std::fs::read(&png_path).expect("written PNG");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
        // The default PNG size is the waveform plot size (520x320).
        assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 520);
        assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 320);

        // An explicit size lands in the IHDR chunk too.
        let small_path = root.path().join("small.png");
        workbench
            .export_png_sized(&small_path, 32, 24)
            .expect("export sized PNG");
        let bytes = std::fs::read(&small_path).expect("written PNG");
        assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 32);
        assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 24);
    }

    #[test]
    fn export_csv_and_png_errors_keep_the_previous_view() {
        let root = TempRoot::new();
        let mut workbench = Workbench::new(None, None).with_results(sine_square_results());
        let names = |workbench: &Workbench| -> Vec<String> {
            workbench
                .waveform
                .as_ref()
                .expect("waveform view")
                .signals()
                .iter()
                .map(|name| name.to_string())
                .collect()
        };
        let before = names(&workbench);
        assert_eq!(before, ["clk", "sin"]);

        // A path under a regular file cannot be created or written.
        let blocker = root.path().join("blocker");
        std::fs::write(&blocker, "not a directory").expect("write blocker file");
        let error = workbench.export_csv(&blocker.join("out.csv")).unwrap_err();
        assert!(error.contains("cannot export CSV"), "{error}");
        assert_eq!(
            workbench.waveform_csv_export_error.as_deref(),
            Some(error.as_str())
        );
        assert_eq!(workbench.waveform_csv_export_confirmation, None);
        assert_eq!(names(&workbench), before);

        let error = workbench.export_png(&blocker.join("out.png")).unwrap_err();
        assert!(error.contains("cannot export PNG"), "{error}");
        assert_eq!(
            workbench.waveform_png_export_error.as_deref(),
            Some(error.as_str())
        );
        assert_eq!(workbench.waveform_png_export_confirmation, None);
        assert_eq!(names(&workbench), before);

        let error = workbench.export_csv(Path::new("")).unwrap_err();
        assert!(error.contains("empty"), "{error}");
        let error = workbench.export_png(Path::new("")).unwrap_err();
        assert!(error.contains("empty"), "{error}");
        let error = workbench
            .export_png_sized(&root.path().join("x.png"), 0, 24)
            .unwrap_err();
        assert!(error.contains("positive"), "{error}");
        assert_eq!(names(&workbench), before);

        // No results loaded at all.
        let mut empty = Workbench::new(None, None);
        let error = empty.export_csv(&root.path().join("x.csv")).unwrap_err();
        assert!(error.contains("no waveform results"), "{error}");
        let error = empty.export_png(&root.path().join("x.png")).unwrap_err();
        assert!(error.contains("no waveform results"), "{error}");
        assert!(empty.waveform.is_none());
    }

    #[gpui_kit::test]
    fn signals_panel_exports_a_typed_vcd_path(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        let out_path = root.path().join("ui-export.vcd");
        let out_text = out_path.to_str().expect("UTF-8 temp path").to_string();
        let workbench = Workbench::new(None, None).with_results(fixture_results());
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Both export surfaces are present: centre waveform panel and
            // the Signals sidebar (activated by loading results).
            assert!(window.try_find("waveform-vcd-export-button").is_some());

            type_into(window, cx, "vcd-export-path-input", &out_text);
            window.click("vcd-export-button", cx);
            window.render_frame(cx);

            let confirmation = window
                .find("vcd-export-confirmation")
                .value()
                .expect("export confirmation")
                .to_string();
            assert!(confirmation.contains(&out_text), "{confirmation}");
            assert!(confirmation.contains("2 signals"), "{confirmation}");
            assert!(window.try_find("vcd-export-error").is_none());
            let text = std::fs::read_to_string(&out_path).expect("written VCD");
            let imported = icstudio_results::read_vcd(&text).expect("exported VCD parses");
            assert_eq!(exported_at(&imported, "top.v(in)", 1.0), 1.0);
            assert_eq!(exported_at(&imported, "top.v(out)", 3.0), 0.0);

            // A non-numeric threshold is rejected before anything is
            // written: it reports `error: ...` and keeps the signals on
            // screen. (Unwritable paths are covered headlessly above.)
            type_into(window, cx, "vcd-export-threshold-input", "abc");
            window.click("vcd-export-button", cx);
            window.render_frame(cx);
            let error = window
                .find("vcd-export-error")
                .value()
                .expect("export error label")
                .to_string();
            assert!(
                error.starts_with("error: export threshold must be a finite number"),
                "{error}"
            );
            assert!(window.try_find("vcd-export-confirmation").is_none());
            assert_eq!(window.find("waveform-signal-v(in)").value(), Some("v(in)"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn waveform_panel_exports_typed_csv_and_png_paths(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        let csv_path = root.path().join("ui-export.csv");
        let csv_text = csv_path.to_str().expect("UTF-8 temp path").to_string();
        let png_path = root.path().join("ui-export.png");
        let png_text = png_path.to_str().expect("UTF-8 temp path").to_string();
        let workbench = Workbench::new(None, None).with_results(fixture_results());
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Both centre-panel export controls sit next to the VCD export.
            assert!(window.try_find("waveform-vcd-export-button").is_some());
            assert!(window.try_find("waveform-csv-export-button").is_some());
            assert!(window.try_find("waveform-png-export-button").is_some());

            // Clicking PNG export with its path field still empty reports
            // `error: ...` and keeps the signals on screen. (Unwritable
            // paths are covered headlessly in the direct export tests.)
            window.click("waveform-png-export-button", cx);
            window.render_frame(cx);
            let error = window
                .find("waveform-png-export-error")
                .value()
                .expect("PNG export error label")
                .to_string();
            assert!(
                error.starts_with("error: enter a PNG export path"),
                "{error}"
            );
            assert!(
                window
                    .try_find("waveform-png-export-confirmation")
                    .is_none()
            );
            assert_eq!(window.find("waveform-signal-v(in)").value(), Some("v(in)"));

            type_into(window, cx, "waveform-png-export-path-input", &png_text);
            window.click("waveform-png-export-button", cx);
            window.render_frame(cx);
            let png_error = window
                .try_find("waveform-png-export-error")
                .and_then(|snapshot| snapshot.value().map(|value| value.to_string()));
            assert!(
                png_error.is_none(),
                "unexpected PNG export error: {png_error:?}"
            );
            let confirmation = window
                .find("waveform-png-export-confirmation")
                .value()
                .expect("PNG export confirmation")
                .to_string();
            assert!(confirmation.contains(&png_text), "{confirmation}");
            assert!(confirmation.contains("2 signals"), "{confirmation}");
            assert!(window.try_find("waveform-png-export-error").is_none());
            let bytes = std::fs::read(&png_path).expect("written PNG");
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");
            assert_eq!(u32::from_be_bytes(bytes[16..20].try_into().unwrap()), 520);
            assert_eq!(u32::from_be_bytes(bytes[20..24].try_into().unwrap()), 320);

            type_into(window, cx, "waveform-csv-export-path-input", &csv_text);
            window.click("waveform-csv-export-button", cx);
            window.render_frame(cx);
            let confirmation = window
                .find("waveform-csv-export-confirmation")
                .value()
                .expect("CSV export confirmation")
                .to_string();
            assert!(confirmation.contains(&csv_text), "{confirmation}");
            assert!(confirmation.contains("2 signals"), "{confirmation}");
            assert!(window.try_find("waveform-csv-export-error").is_none());
            let text = std::fs::read_to_string(&csv_path).expect("written CSV");
            assert_eq!(
                text,
                "axis,v(in),v(out)\n0,0,1\n1,1,0.5\n2,0.5,0.25\n3,2,0\n"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn signals_panel_imports_a_typed_vcd_path(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        let path = write_vcd_file(root.path(), "top.vcd", vcd_fixture_text());
        let path_text = path.to_str().expect("UTF-8 temp path");
        let (window, _content) = open_workbench(cx, Workbench::new(None, None));

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // The first frame created the input states; the second paints them.
            window.render_frame(cx);

            window.click("sidebar-tab-signals", cx);
            window.render_frame(cx);
            assert!(window.try_find("vcd-path-input").is_some());
            assert!(window.find("vcd-import-hint").visible());

            type_into(window, cx, "vcd-path-input", path_text);
            window.click("vcd-import-button", cx);

            assert_eq!(
                window.find("waveform-signal-top.clk").value(),
                Some("top.clk")
            );
            assert_eq!(window.find("waveform-signal-top.q").value(), Some("top.q"));
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 1 logic")
            );
            assert!(window.try_find("vcd-error").is_none());

            // A path that does not exist reports `error: ...` and keeps the
            // imported signals on screen.
            let bad_path = format!("{path_text}x");
            type_into(window, cx, "vcd-path-input", &bad_path);
            window.click("vcd-import-button", cx);
            let error = window
                .find("vcd-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(error.starts_with("error: cannot read VCD"), "{error}");
            assert_eq!(
                window.find("waveform-signal-top.clk").value(),
                Some("top.clk")
            );
            assert_eq!(
                window.find("waveform-measure-value").value(),
                Some("max = 1 logic")
            );
        })
        .unwrap();
    }

    // --- Editable schematic through the revision-checked store ---

    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use icstudio_schematic::{
        DeviceKind, Instance, PatchOp, PinDirection, PinShape, Schematic, SchematicPatch,
        SchematicStore, Symbol, SymbolPatch, SymbolPatchOp, SymbolPin, SymbolShape, SymbolStore,
    };

    static TEMPORARY: AtomicU64 = AtomicU64::new(0);

    /// Unique temp project root, removed on drop.
    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "icstudio-ui-workbench-{}-{}",
                std::process::id(),
                TEMPORARY.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("create temp project root");
            TempRoot(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The stored fixture: M1 (nmos, w=1u) and R1 (10k), schematic "amp".
    fn stored_fixture() -> Schematic {
        let m1 = Instance::primitive(
            "M1",
            DeviceKind::Mosfet,
            vec!["d".into(), "g".into(), "s".into(), "b".into()],
            "nmos",
        )
        .expect("M1")
        .with_parameter("w", "1u")
        .expect("w");
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "10k",
        )
        .expect("R1");
        Schematic::new("amp")
            .expect("schematic")
            .with_instance(m1)
            .expect("add M1")
            .with_instance(r1)
            .expect("add R1")
    }

    /// Saves the fixture at revision 1 and returns its temp root.
    fn root_with_fixture() -> TempRoot {
        let root = TempRoot::new();
        let saved = SchematicStore::save(root.path(), 0, &stored_fixture()).expect("save fixture");
        assert_eq!(saved.revision(), 1);
        root
    }

    fn open_workbench(
        cx: &mut TestAppContext,
        workbench: Workbench,
    ) -> (gpui_kit::AnyWindowHandle, Entity<Workbench>) {
        cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        // Tall and wide enough for the canvas and every form field.
                        size: size(px(ds::window::EDITOR.0), px(ds::window::EDITOR.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| workbench),
            )
            .expect("open test window")
        })
    }

    /// Like [`open_workbench`] in a taller window: with an instance
    /// selected, the inspector column (properties plus the layout editor
    /// at its bottom) is taller than the default test window, which
    /// would leave the editor's bottom buttons outside the visible area
    /// the test harness clicks in.
    fn open_tall_workbench(
        cx: &mut TestAppContext,
        workbench: Workbench,
    ) -> (gpui_kit::AnyWindowHandle, Entity<Workbench>) {
        cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(ds::window::EDITOR.0), px(1500.0)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| workbench),
            )
            .expect("open test window")
        })
    }

    /// Clicks a text field and types into it.
    fn type_into(window: &mut Window, cx: &mut gpui_kit::App, id: &'static str, text: &str) {
        window.click(id, cx);
        window.input(text, cx);
    }

    fn stored(root: &Path, expected_revision: u64) -> Schematic {
        let schematic = SchematicStore::open(root, "amp").expect("reopen schematic");
        assert_eq!(
            schematic.revision(),
            expected_revision,
            "durable revision after reopen"
        );
        schematic
    }

    #[gpui_kit::test]
    fn opens_schematic_from_the_store(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_fixture();
        let workbench = Workbench::open_schematic(root.path(), "amp").expect("open schematic");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("schematic-instance-M1").visible());
            assert!(window.find("schematic-instance-R1").visible());
            assert_eq!(
                window.find("inspector-schematic-name").value(),
                Some("schematic: amp")
            );
            assert_eq!(
                window.find("inspector-schematic-revision").value(),
                Some("revision: 1")
            );
            assert_eq!(
                window.find("inspector-schematic-store").value(),
                Some("store: amp")
            );
        })
        .unwrap();
        stored(root.path(), 1);
    }

    /// V1 drives `in`; R1/R2 divide it onto `out` (out = 0.5 V).
    fn divider_fixture() -> Schematic {
        let nets = |names: &[&str]| names.iter().map(|name| name.to_string()).collect();
        Schematic::new("divider")
            .expect("schematic")
            .with_port("in")
            .expect("port in")
            .with_port("out")
            .expect("port out")
            .with_instance(
                Instance::primitive("V1", DeviceKind::VoltageSource, nets(&["in", "0"]), "1")
                    .expect("V1"),
            )
            .expect("add V1")
            .with_instance(
                Instance::primitive("R1", DeviceKind::Resistor, nets(&["in", "out"]), "1k")
                    .expect("R1"),
            )
            .expect("add R1")
            .with_instance(
                Instance::primitive("R2", DeviceKind::Resistor, nets(&["out", "0"]), "1k")
                    .expect("R2"),
            )
            .expect("add R2")
    }

    #[gpui_kit::test]
    fn simulate_action_runs_op_and_annotates_the_canvas(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        icstudio_project::ProjectStore::create(
            root.path(),
            "simulate-demo",
            ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
        )
        .expect("create project");
        SchematicStore::save(root.path(), 0, &divider_fixture()).expect("save divider");
        let workbench = Workbench::open_schematic(root.path(), "divider").expect("open schematic");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("simulate-schematic", cx);

            // The shared summary is stored and shown in the inspector.
            let run = window
                .find("inspector-simulate-run")
                .value()
                .expect("run label")
                .to_string();
            assert!(run.starts_with("run: divider-op-"), "{run}");
            assert_eq!(
                window.find("inspector-simulate-analysis").value(),
                Some("analysis: op")
            );
            assert_eq!(
                window.find("inspector-net-out").value(),
                Some("out = 0.500")
            );

            // The canvas annotates each pin with its net and 3-decimal voltage.
            assert_eq!(
                window.find("schematic-pin-annotation-R1-1").value(),
                Some("out 0.500")
            );
            assert_eq!(
                window.find("schematic-pin-annotation-V1-0").value(),
                Some("in 1.000")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn adds_instance_through_the_form_and_saves_a_new_revision(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_fixture();
        let workbench = Workbench::open_schematic(root.path(), "amp").expect("open schematic");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // The first frame created the form states; the second paints them.
            window.render_frame(cx);
            type_into(window, cx, "add-instance-name", "M2");
            type_into(window, cx, "add-instance-master", "primitive:mosfet");
            type_into(window, cx, "add-instance-terminals", "d,g,s,b");
            type_into(window, cx, "add-instance-model", "nmos");
            window.click("add-instance-apply", cx);

            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-schematic-revision").value(),
                Some("revision: 2")
            );
            assert!(window.find("schematic-instance-M2").visible());
            let reopened = SchematicStore::open(root.path(), "amp").expect("reopen");
            assert_eq!(reopened.revision(), 2);
            assert!(reopened.instances().contains_key("M2"));

            // An invalid patch (duplicate name) is rejected: the error is
            // shown and neither memory nor the file advances.
            type_into(window, cx, "add-instance-name", "M2");
            type_into(window, cx, "add-instance-master", "primitive:mosfet");
            type_into(window, cx, "add-instance-terminals", "d,g,s,b");
            type_into(window, cx, "add-instance-model", "nmos");
            window.click("add-instance-apply", cx);
            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(
                error.contains("already exists"),
                "unexpected error: {error}"
            );
            assert_eq!(
                window.find("inspector-schematic-revision").value(),
                Some("revision: 2")
            );
            assert_eq!(
                SchematicStore::open(root.path(), "amp")
                    .expect("reopen")
                    .revision(),
                2
            );
        })
        .unwrap();

        let reopened = stored(root.path(), 2);
        let m2 = reopened.instances().get("M2").expect("M2 persisted");
        assert_eq!(m2.master().text(), "primitive:mosfet");
        assert_eq!(m2.terminals(), ["d", "g", "s", "b"]);
        assert_eq!(m2.model_or_value(), "nmos");
    }

    #[gpui_kit::test]
    fn removes_instances_and_edits_parameters_through_the_inspector(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_fixture();
        let workbench = Workbench::open_schematic(root.path(), "amp").expect("open schematic");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Select R1, then set a parameter through the form.
            window.click("schematic-instance-R1", cx);
            assert_eq!(
                window.find("inspector-editing").value(),
                Some("editing: R1")
            );
            type_into(window, cx, "parameter-key", "value");
            type_into(window, cx, "parameter-value", "2k");
            window.click("set-parameter-apply", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-schematic-revision").value(),
                Some("revision: 2")
            );
            let reopened = stored(root.path(), 2);
            assert_eq!(
                reopened.instances()["R1"]
                    .parameters()
                    .get("value")
                    .map(String::as_str),
                Some("2k")
            );

            // Remove the same parameter: the form was cleared after the save.
            type_into(window, cx, "parameter-key", "value");
            window.click("remove-parameter", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-schematic-revision").value(),
                Some("revision: 3")
            );
            let reopened = stored(root.path(), 3);
            assert!(
                !reopened.instances()["R1"]
                    .parameters()
                    .contains_key("value")
            );

            // Remove the selected instance.
            window.click("remove-selected", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-schematic-revision").value(),
                Some("revision: 4")
            );
            assert!(window.try_find("schematic-instance-R1").is_none());
            assert!(window.find("schematic-instance-M1").visible());
            let reopened = stored(root.path(), 4);
            assert!(!reopened.instances().contains_key("R1"));
            assert_eq!(
                reopened.instances()["M1"]
                    .parameters()
                    .get("w")
                    .map(String::as_str),
                Some("1u")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn stale_revision_is_rejected_without_overwriting_the_newer_file(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_fixture();

        // The workbench reads revision 1 first...
        let workbench = Workbench::open_schematic(root.path(), "amp").expect("open schematic");

        // ...then another writer advances the file behind its back.
        let external = SchematicPatch::new(vec![PatchOp::remove_instance("R1").expect("op")])
            .apply(&SchematicStore::open(root.path(), "amp").expect("open"))
            .expect("external patch");
        let bumped = SchematicStore::save(root.path(), 1, &external).expect("external save");
        assert_eq!(bumped.revision(), 2);

        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("schematic-instance-M1", cx);
            type_into(window, cx, "parameter-key", "l");
            type_into(window, cx, "parameter-value", "2u");
            window.click("set-parameter-apply", cx);

            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(
                error.contains("revision conflict: expected 1, current 2"),
                "unexpected error: {error}"
            );
            // In-memory state did not advance, and the selected instance is
            // unchanged apart from the rejected parameter.
            assert_eq!(
                window.find("inspector-schematic-revision").value(),
                Some("revision: 1")
            );
            assert_eq!(
                window.find("inspector-instance-parameters").value(),
                Some("parameters: w=1u")
            );
            // The stale canvas still shows the instance the newer file removed.
            assert!(window.find("schematic-instance-R1").visible());

            // The newer file on disk was not overwritten.
            let on_disk = SchematicStore::open(root.path(), "amp").expect("reopen");
            assert_eq!(on_disk.revision(), 2);
            assert!(!on_disk.instances().contains_key("R1"));
            assert!(
                !on_disk.instances()["M1"].parameters().contains_key("l"),
                "the rejected edit must not reach the disk"
            );
        })
        .unwrap();
    }

    // --- Editable layout through the revision-checked store ---

    use icstudio_project::{Instance as LayoutInstance, LayoutCell, Transform};

    fn rectangle(
        layer: u16,
        datatype: u16,
        min_x: i64,
        min_y: i64,
        max_x: i64,
        max_y: i64,
    ) -> LayoutShape {
        LayoutShape {
            layer,
            datatype,
            geometry: Geometry::Rectangle(
                LayoutRect::new(min_x, min_y, max_x, max_y).expect("fixture rectangle"),
            ),
        }
    }

    /// TOP holds a rectangle, a path, a polygon, and one LEAF instance whose
    /// cell holds a rectangle: four flattened shapes in draw order.
    fn fixture_layout() -> Layout {
        let leaf = LayoutCell {
            name: "LEAF".to_string(),
            shapes: vec![rectangle(10, 2, 0, 0, 60, 40)],
            instances: Vec::new(),
        };
        let top = LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![
                rectangle(1, 0, 100, 100, 300, 200),
                LayoutShape {
                    layer: 3,
                    datatype: 1,
                    geometry: Geometry::Path {
                        points: vec![(100, 250), (200, 280), (300, 250)],
                        width: 4,
                    },
                },
                LayoutShape {
                    layer: 5,
                    datatype: 0,
                    geometry: Geometry::Polygon(vec![(100, 320), (180, 320), (140, 380)]),
                },
            ],
            instances: vec![LayoutInstance {
                name: "leaf".to_string(),
                cell: "LEAF".to_string(),
                origin: (400, 100),
                transform: Transform::R0,
            }],
        };
        let mut cells = BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        Layout {
            name: "chip".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    /// Saves the fixture at revision 1 and returns its temp root.
    fn root_with_layout_fixture() -> TempRoot {
        let root = TempRoot::new();
        let revision =
            LayoutStore::save_at(root.path(), 0, &fixture_layout()).expect("save fixture");
        assert_eq!(revision, 1);
        root
    }

    fn stored_layout(root: &Path, expected_revision: u64) -> Layout {
        let (layout, revision) = LayoutStore::open(root, "chip").expect("reopen layout");
        assert_eq!(revision, expected_revision, "durable revision after reopen");
        layout
    }

    #[gpui_kit::test]
    fn opens_layout_from_the_store_and_selects_shapes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            // Cell tree: the top cell and its instance row with layer counts.
            let top = window.find("layout-tree-TOP");
            assert!(top.visible());
            assert_eq!(top.role(), Some(Role::TreeItem));
            let top_label = top.label().expect("top row label").to_string();
            assert!(top_label.contains("1/0: 1"), "{top_label}");
            assert!(top_label.contains("3/1: 1"), "{top_label}");
            assert!(top_label.contains("5/0: 1"), "{top_label}");
            let leaf = window.find("layout-tree-TOP/leaf");
            let leaf_label = leaf.label().expect("leaf row label").to_string();
            assert!(leaf_label.contains("leaf \u{2192} LEAF"), "{leaf_label}");
            assert!(leaf_label.contains("10/2: 1"), "{leaf_label}");
            assert_eq!(
                window.find("layout-layers").value(),
                Some("layers: 1/0, 3/1, 5/0, 10/2")
            );

            // Canvas: every flattened shape is an absolutely positioned box.
            assert!(window.find("layout-shape-0").visible());
            assert!(window.find("layout-shape-1").visible());
            assert!(window.find("layout-shape-2").visible());
            assert!(window.find("layout-shape-3").visible());

            // Store identity in the inspector.
            assert_eq!(
                window.find("inspector-layout-name").value(),
                Some("layout: TOP")
            );
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );
            assert_eq!(
                window.find("inspector-layout-store").value(),
                Some("store: chip")
            );
            assert!(window.find("inspector-shape-none").visible());

            // Click the TOP rectangle: it becomes selected and inspected.
            window.click("layout-shape-0", cx);
            assert_eq!(window.find("layout-shape-0").selected(), Some(true));
            assert_eq!(
                window.find("inspector-shape-cell").value(),
                Some("cell: TOP")
            );
            assert_eq!(
                window.find("inspector-shape-layer").value(),
                Some("layer: 1/0")
            );
            let geometry = window
                .find("inspector-shape-geometry")
                .value()
                .expect("geometry label")
                .to_string();
            assert!(geometry.starts_with("geometry: rectangle"), "{geometry}");
            let bbox = window
                .find("inspector-shape-bbox")
                .value()
                .expect("bbox label")
                .to_string();
            assert!(
                bbox.starts_with("bbox: x=14.4 y=12.0 w=240.0 h=120.0"),
                "{bbox}"
            );

            // Click the instance's shape: the inspector reports the cell path.
            window.click("layout-shape-3", cx);
            assert_eq!(
                window.find("inspector-shape-cell").value(),
                Some("cell: TOP / LEAF")
            );
            assert_eq!(
                window.find("inspector-shape-layer").value(),
                Some("layer: 10/2")
            );
        })
        .unwrap();
        // Opening does not change the stored revision.
        stored_layout(root.path(), 1);
    }

    #[gpui_kit::test]
    fn adds_a_rectangle_through_the_form(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // The first frame created the form states; the second paints them.
            window.render_frame(cx);
            type_into(window, cx, "add-rect-layer", "2");
            type_into(window, cx, "add-rect-datatype", "3");
            type_into(window, cx, "add-rect-x", "10");
            type_into(window, cx, "add-rect-y", "20");
            type_into(window, cx, "add-rect-w", "30");
            type_into(window, cx, "add-rect-h", "40");
            window.click("add-rect-apply", cx);

            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
        })
        .unwrap();

        let reopened = stored_layout(root.path(), 2);
        let added = reopened.cells["TOP"].shapes.last().expect("added shape");
        assert_eq!(added.layer, 2);
        assert_eq!(added.datatype, 3);
        assert_eq!(
            added.geometry,
            Geometry::Rectangle(LayoutRect::new(10, 20, 40, 60).unwrap())
        );
    }

    #[gpui_kit::test]
    fn moves_and_removes_the_selected_shape(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Move the TOP rectangle by (+5, -5).
            window.click("layout-shape-0", cx);
            type_into(window, cx, "move-dx", "5");
            type_into(window, cx, "move-dy", "-5");
            window.click("move-selected", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
            let moved = stored_layout(root.path(), 2);
            assert_eq!(
                moved.cells["TOP"].shapes[0].geometry,
                Geometry::Rectangle(LayoutRect::new(105, 95, 305, 195).unwrap())
            );

            // Remove the same (still selected) shape.
            window.click("remove-selected-shape", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 3")
            );
            assert!(window.find("inspector-shape-none").visible());
            let removed = stored_layout(root.path(), 3);
            assert_eq!(removed.cells["TOP"].shapes.len(), 2);
            assert!(
                !removed.cells["TOP"]
                    .shapes
                    .iter()
                    .any(|shape| shape.layer == 1),
                "the removed rectangle must not survive on disk"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn stretch_chop_and_merge_the_selected_rectangle(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Select the TOP rectangle (100,100)-(300,200) and stretch its
            // right edge out by one grid step (+50 dbu): one revision,
            // verified from disk.
            window.click("layout-shape-0", cx);
            let status = window
                .find("shape-ops-status")
                .value()
                .expect("shape ops status")
                .to_string();
            assert!(status.contains("rectangle selected"), "{status}");
            assert_ne!(window.find("stretch-plus-x").disabled(), Some(true));
            assert_ne!(window.find("chop-vertical").disabled(), Some(true));
            assert_ne!(window.find("merge-selected-shape").disabled(), Some(true));

            window.click("stretch-plus-x", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
            let stretched = stored_layout(root.path(), 2);
            assert_eq!(
                stretched.cells["TOP"].shapes[0].geometry,
                Geometry::Rectangle(LayoutRect::new(100, 100, 350, 200).unwrap()),
                "right edge stretched by one 50 dbu grid step"
            );

            // Chop vertically at the snapped centre: the centre x=225 snaps
            // to 250, splitting the rectangle into two pieces in one more
            // revision.
            window.click("chop-vertical", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 3")
            );
            assert!(window.find("layout-shape-4").visible());
            let chopped = stored_layout(root.path(), 3);
            assert_eq!(chopped.cells["TOP"].shapes.len(), 4);
            assert_eq!(
                chopped.cells["TOP"].shapes[0].geometry,
                Geometry::Rectangle(LayoutRect::new(100, 100, 250, 200).unwrap())
            );
            assert_eq!(
                chopped.cells["TOP"].shapes[1].geometry,
                Geometry::Rectangle(LayoutRect::new(250, 100, 350, 200).unwrap())
            );
            let status = window
                .find("shape-ops-status")
                .value()
                .expect("shape ops status after chop")
                .to_string();
            assert!(status.contains("touching: shape 1"), "{status}");

            // Merge with the first touching neighbor (the other piece):
            // back to the single stretched rectangle, one more revision.
            window.click("merge-selected-shape", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 4")
            );
            assert!(window.try_find("layout-shape-4").is_none());
            let merged = stored_layout(root.path(), 4);
            assert_eq!(merged.cells["TOP"].shapes.len(), 3);
            assert_eq!(
                merged.cells["TOP"].shapes[0].geometry,
                Geometry::Rectangle(LayoutRect::new(100, 100, 350, 200).unwrap()),
                "the chopped pieces recombine into the stretched rectangle"
            );
        })
        .unwrap();

        // The final state on disk is exactly the merged rectangle.
        let reopened = stored_layout(root.path(), 4);
        assert_eq!(reopened.cells["TOP"].shapes.len(), 3);
    }

    #[gpui_kit::test]
    fn shape_ops_are_unavailable_for_a_non_rectangle_selection(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The TOP path shape: stretch/chop/merge explain why they are
            // unavailable and stay disabled, with no revision spent.
            window.click("layout-shape-1", cx);
            let status = window
                .find("shape-ops-status")
                .value()
                .expect("shape ops status")
                .to_string();
            assert!(status.contains("path"), "{status}");
            assert!(status.contains("not a rectangle"), "{status}");
            for id in [
                "stretch-minus-x",
                "stretch-plus-x",
                "stretch-minus-y",
                "stretch-plus-y",
                "chop-vertical",
                "chop-horizontal",
                "merge-selected-shape",
            ] {
                assert_eq!(window.find(id).disabled(), Some(true), "{id}");
            }
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );
        })
        .unwrap();

        stored_layout(root.path(), 1);
    }

    #[gpui_kit::test]
    fn layout_instance_rotate_and_mirror_commit_one_revision_each(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_tall_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // No selection yet: rotate/mirror are disabled and say why,
            // and no transform is shown for a nonexistent selection.
            let status = window
                .find("instance-transform-status")
                .value()
                .expect("instance transform status")
                .to_string();
            assert!(status.contains("no instance selected"), "{status}");
            assert_eq!(window.find("layout-instance-rotate").disabled(), Some(true));
            assert_eq!(window.find("layout-instance-mirror").disabled(), Some(true));
            assert!(
                window
                    .try_find("inspector-layout-instance-transform")
                    .is_none()
            );

            // Top-level hierarchy mode: clicking the LEAF rectangle
            // selects the `leaf` instance occurrence (R0, origin
            // (400, 100)) instead of the shape inside it.
            window.click("hierarchy-mode-toggle", cx);
            window.click("layout-shape-3", cx);
            assert_eq!(
                window.find("inspector-layout-instance").value(),
                Some("instance: leaf")
            );
            assert_eq!(
                window.find("inspector-layout-instance-transform").value(),
                Some("transform: R0")
            );
            assert_ne!(window.find("layout-instance-rotate").disabled(), Some(true));
            assert_ne!(window.find("layout-instance-mirror").disabled(), Some(true));
            let bbox_before = window
                .find("inspector-layout-instance-bbox")
                .value()
                .expect("instance bbox")
                .to_string();

            // Rotate: R0 -> R90, exactly one revision, verified from disk.
            window.click("layout-instance-rotate", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
            assert_eq!(
                window.find("inspector-layout-instance-transform").value(),
                Some("transform: R90")
            );
            assert_eq!(
                stored_layout(root.path(), 2).cells["TOP"].instances[0].transform,
                Transform::R90
            );
            let bbox_after_rotate = window
                .find("inspector-layout-instance-bbox")
                .value()
                .expect("instance bbox after rotate")
                .to_string();
            assert_ne!(
                bbox_after_rotate, bbox_before,
                "the rebuilt scene reflects the new transform"
            );

            // Mirror: toggles the mirror bit, angle preserved
            // (R90 -> MXR90), one more revision, verified from disk. The
            // selection survives the commit, so editing can continue.
            window.click("layout-instance-mirror", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 3")
            );
            assert_eq!(
                window.find("inspector-layout-instance-transform").value(),
                Some("transform: MXR90")
            );
            assert_eq!(
                stored_layout(root.path(), 3).cells["TOP"].instances[0].transform,
                Transform::MXR90
            );

            // Rotating again cycles on within the mirrored set
            // (MXR90 -> MY), and mirroring again clears the mirror bit
            // (MY -> R180): one revision each, verified from disk.
            window.click("layout-instance-rotate", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 4")
            );
            assert_eq!(
                window.find("inspector-layout-instance-transform").value(),
                Some("transform: MY")
            );
            assert_eq!(
                stored_layout(root.path(), 4).cells["TOP"].instances[0].transform,
                Transform::MY
            );

            window.click("layout-instance-mirror", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 5")
            );
            assert_eq!(
                window.find("inspector-layout-instance-transform").value(),
                Some("transform: R180")
            );
            assert_eq!(
                stored_layout(root.path(), 5).cells["TOP"].instances[0].transform,
                Transform::R180
            );
        })
        .unwrap();

        // The final state on disk is exactly the last committed transform.
        assert_eq!(
            stored_layout(root.path(), 5).cells["TOP"].instances[0].transform,
            Transform::R180
        );
    }

    #[gpui_kit::test]
    fn layout_instance_transform_is_unavailable_without_an_instance_selection(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_tall_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // A selected shape (Through mode, the TOP rectangle) is not
            // an instance occurrence: rotate/mirror stay disabled, show
            // no transform, and spend no revision.
            window.click("layout-shape-0", cx);
            let status = window
                .find("instance-transform-status")
                .value()
                .expect("instance transform status")
                .to_string();
            assert!(status.contains("no instance selected"), "{status}");
            assert_eq!(window.find("layout-instance-rotate").disabled(), Some(true));
            assert_eq!(window.find("layout-instance-mirror").disabled(), Some(true));
            assert!(
                window
                    .try_find("inspector-layout-instance-transform")
                    .is_none()
            );
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );
        })
        .unwrap();

        let stored = stored_layout(root.path(), 1);
        assert_eq!(
            stored.cells["TOP"].instances[0].transform,
            Transform::R0,
            "nothing was committed for a shape selection"
        );
    }

    #[gpui_kit::test]
    fn stale_layout_instance_rotate_is_rejected_without_a_revision(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        // The workbench reads revision 1 first...
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        // ...then another writer advances the file behind its back.
        let (mut external, revision) = LayoutStore::open(root.path(), "chip").expect("open");
        assert_eq!(revision, 1);
        external.cells.get_mut("TOP").unwrap().instances[0].transform = Transform::R180;
        assert_eq!(LayoutStore::save_at(root.path(), 1, &external).unwrap(), 2);

        let (window, _content) = open_tall_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("hierarchy-mode-toggle", cx);
            window.click("layout-shape-3", cx);
            window.click("layout-instance-rotate", cx);

            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(
                error.contains("revision conflict: expected 1, current 2"),
                "unexpected error: {error}"
            );
            // In-memory state did not advance and the newer file survived.
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );
            assert_eq!(
                window.find("inspector-layout-instance-transform").value(),
                Some("transform: R0")
            );
            assert_eq!(LayoutStore::revision(root.path(), "chip").unwrap(), 2);
        })
        .unwrap();

        assert_eq!(
            stored_layout(root.path(), 2).cells["TOP"].instances[0].transform,
            Transform::R180,
            "the rejected rotate did not overwrite the newer file"
        );
    }

    #[gpui_kit::test]
    fn a_chop_that_snaps_onto_the_edge_is_rejected_without_a_revision(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The LEAF rectangle is 60x40 dbu: its centre y=20 snaps to 0,
            // which is its bottom edge, so the horizontal chop is rejected
            // and both memory (revision) and disk stay untouched.
            window.click("layout-shape-3", cx);
            window.click("chop-horizontal", cx);
            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(
                error.contains("strictly inside"),
                "unexpected error: {error}"
            );
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );
        })
        .unwrap();

        let on_disk = stored_layout(root.path(), 1);
        assert_eq!(
            on_disk.cells["LEAF"].shapes[0].geometry,
            Geometry::Rectangle(LayoutRect::new(0, 0, 60, 40).unwrap()),
            "the rejected chop must not reach the disk"
        );
    }

    #[gpui_kit::test]
    fn stale_revision_is_rejected_without_overwriting_the_newer_layout(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();

        // The workbench reads revision 1 first...
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");

        // ...then another writer advances the file behind its back.
        let (mut external, revision) = LayoutStore::open(root.path(), "chip").expect("open");
        assert_eq!(revision, 1);
        external
            .cells
            .get_mut("TOP")
            .unwrap()
            .shapes
            .push(rectangle(7, 0, 500, 500, 520, 520));
        assert_eq!(LayoutStore::save_at(root.path(), 1, &external).unwrap(), 2);

        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("layout-shape-0", cx);
            type_into(window, cx, "move-dx", "9");
            type_into(window, cx, "move-dy", "9");
            window.click("move-selected", cx);

            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(
                error.contains("revision conflict: expected 1, current 2"),
                "unexpected error: {error}"
            );
            // In-memory state did not advance.
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );

            // The newer file on disk was not overwritten.
            let on_disk = stored_layout(root.path(), 2);
            assert_eq!(on_disk.cells["TOP"].shapes.len(), 4);
            assert_eq!(
                on_disk.cells["TOP"].shapes[0].geometry,
                Geometry::Rectangle(LayoutRect::new(100, 100, 300, 200).unwrap()),
                "the rejected move must not reach the disk"
            );
        })
        .unwrap();
    }

    // --- Mouse drawing tools on the layout canvas (Draw mode) ---

    /// TOP holds two corner rectangles on layers 1/0 and 7/3, leaving the
    /// middle of the canvas empty for drawing gestures.
    fn draw_fixture_layout() -> Layout {
        let top = LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![
                rectangle(1, 0, 0, 0, 100, 100),
                rectangle(7, 3, 400, 200, 500, 300),
            ],
            instances: Vec::new(),
        };
        let mut cells = BTreeMap::new();
        cells.insert("TOP".to_string(), top);
        Layout {
            name: "chip".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    fn root_with_draw_fixture() -> TempRoot {
        let root = TempRoot::new();
        let revision =
            LayoutStore::save_at(root.path(), 0, &draw_fixture_layout()).expect("save fixture");
        assert_eq!(revision, 1);
        root
    }

    /// Canvas-local pixel position of a dbu point under the fitted
    /// viewport, so tests can aim at exact snapped coordinates.
    fn draw_screen(layout: &Layout, dbu: (i64, i64)) -> (f32, f32) {
        let viewport = fitted_layout_viewport(layout);
        (
            dbu.0 as f32 * viewport.scale + viewport.offset_x,
            dbu.1 as f32 * viewport.scale + viewport.offset_y,
        )
    }

    fn draw_window_point(
        window: &mut Window,
        layout: &Layout,
        dbu: (i64, i64),
    ) -> gpui_kit::Point<gpui_kit::Pixels> {
        let origin = window.find("layout-canvas").bounds().origin;
        let (x, y) = draw_screen(layout, dbu);
        point(origin.x + px(x), origin.y + px(y))
    }

    fn click_layout_dbu(
        window: &mut Window,
        cx: &mut gpui_kit::App,
        layout: &Layout,
        dbu: (i64, i64),
    ) {
        let (x, y) = draw_screen(layout, dbu);
        window.click_at("layout-canvas", point(px(x), px(y)), cx);
    }

    fn double_click_layout_dbu(
        window: &mut Window,
        cx: &mut gpui_kit::App,
        layout: &Layout,
        dbu: (i64, i64),
    ) {
        let (x, y) = draw_screen(layout, dbu);
        window.click_with_options(
            "layout-canvas",
            gpui_kit::test::ClickOptions::new()
                .with_offset(point(px(x), px(y)))
                .with_count(2),
            cx,
        );
    }

    fn enter_draw_tool(window: &mut Window, cx: &mut gpui_kit::App, tool_id: &'static str) {
        window.click("mode-draw", cx);
        window.click(tool_id, cx);
    }

    #[gpui_kit::test]
    fn draw_rectangle_drag_commits_one_snapped_revision(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The palette pick supplies the layer while the typed fields
            // stay empty.
            window.click("layout-layer-7-3", cx);
            assert_eq!(
                window.find("layout-active-layer").value(),
                Some("active layer: 7/3")
            );

            enter_draw_tool(window, cx, "draw-tool-rectangle");
            assert_eq!(window.find("status-mode").value(), Some("mode: Draw"));
            assert!(window.find("draw-tool-rectangle").visible());

            let from = draw_window_point(window, &layout, (150, 50));
            let to = draw_window_point(window, &layout, (300, 150));
            mouse_down_at(window, cx, from, 1);
            mouse_move_at(window, cx, to, true);
            assert!(
                window.find("draw-preview-rect").visible(),
                "the snapped rectangle preview paints during the drag"
            );
            mouse_up_at(window, cx, to);

            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
            assert!(window.try_find("draw-preview-rect").is_none());
        })
        .unwrap();

        // Exactly one revision carrying the drawn rectangle on the active
        // layer, verified from disk.
        let reopened = stored_layout(root.path(), 2);
        assert_eq!(reopened.cells["TOP"].shapes.len(), 3);
        let added = reopened.cells["TOP"].shapes.last().expect("drawn shape");
        assert_eq!(added.layer, 7);
        assert_eq!(added.datatype, 3);
        assert_eq!(
            added.geometry,
            Geometry::Rectangle(LayoutRect::new(150, 50, 300, 150).unwrap())
        );
        if let Geometry::Rectangle(rect) = added.geometry {
            for coordinate in [rect.min_x, rect.min_y, rect.max_x, rect.max_y] {
                assert_eq!(coordinate % ds::draw::SNAP_DBU, 0, "snapped coordinate");
            }
        }
    }

    #[gpui_kit::test]
    fn draw_escape_cancels_the_gesture_then_unwinds_draw(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            enter_draw_tool(window, cx, "draw-tool-rectangle");

            let from = draw_window_point(window, &layout, (150, 50));
            let to = draw_window_point(window, &layout, (300, 150));
            mouse_down_at(window, cx, from, 1);
            mouse_move_at(window, cx, to, true);
            assert!(window.find("draw-preview-rect").visible());

            // First Esc cancels only the gesture: still in Draw, and the
            // following release commits nothing.
            window.press("escape", cx);
            assert!(window.try_find("draw-preview-rect").is_none());
            assert_eq!(window.find("status-mode").value(), Some("mode: Draw"));
            mouse_up_at(window, cx, to);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );

            // Second Esc unwinds Draw to Select.
            window.press("escape", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Select"));

            // Collected path points unwind the same way: first Esc drops
            // the points (still Draw), second Esc leaves Draw.
            enter_draw_tool(window, cx, "draw-tool-path");
            click_layout_dbu(window, cx, &layout, (150, 50));
            assert!(window.find("draw-preview-point-0").visible());
            window.press("escape", cx);
            assert!(window.try_find("draw-preview-point-0").is_none());
            assert_eq!(window.find("status-mode").value(), Some("mode: Draw"));
            window.press("escape", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Select"));
        })
        .unwrap();

        let reopened = stored_layout(root.path(), 1);
        assert_eq!(
            reopened.cells["TOP"].shapes.len(),
            2,
            "the cancelled drag must not reach the disk"
        );
    }

    #[gpui_kit::test]
    fn draw_rectangle_press_without_movement_commits_nothing(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("layout-layer-7-3", cx);
            enter_draw_tool(window, cx, "draw-tool-rectangle");
            click_layout_dbu(window, cx, &layout, (150, 50));
            // A press on an existing shape never starts a rectangle drag.
            click_layout_dbu(window, cx, &layout, (50, 50));
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );
        })
        .unwrap();

        let reopened = stored_layout(root.path(), 1);
        assert_eq!(reopened.cells["TOP"].shapes.len(), 2);
    }

    #[gpui_kit::test]
    fn draw_typed_layer_fields_win_over_the_active_layer(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("layout-layer-7-3", cx);
            type_into(window, cx, "add-rect-layer", "2");
            type_into(window, cx, "add-rect-datatype", "9");
            enter_draw_tool(window, cx, "draw-tool-rectangle");

            let from = draw_window_point(window, &layout, (150, 50));
            let to = draw_window_point(window, &layout, (300, 150));
            window.drag(from, to, cx);
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();

        let reopened = stored_layout(root.path(), 2);
        let added = reopened.cells["TOP"].shapes.last().expect("drawn shape");
        assert_eq!((added.layer, added.datatype), (2, 9), "typed fields win");
        assert_eq!(
            added.geometry,
            Geometry::Rectangle(LayoutRect::new(150, 50, 300, 150).unwrap())
        );
    }

    #[gpui_kit::test]
    fn draw_path_clicks_commit_exact_points(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("layout-layer-7-3", cx);
            enter_draw_tool(window, cx, "draw-tool-path");

            click_layout_dbu(window, cx, &layout, (150, 50));
            click_layout_dbu(window, cx, &layout, (300, 50));
            click_layout_dbu(window, cx, &layout, (300, 150));
            assert!(
                window.find("draw-preview-point-2").visible(),
                "the live polyline preview shows the collected vertices"
            );
            window.press("enter", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
            assert!(window.try_find("draw-preview-point-2").is_none());

            // A typed width overrides the default; a double-click finish
            // commits the second path in one more revision.
            type_into(window, cx, "draw-path-width", "30");
            click_layout_dbu(window, cx, &layout, (150, 250));
            double_click_layout_dbu(window, cx, &layout, (250, 250));
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 3")
            );
        })
        .unwrap();

        let reopened = stored_layout(root.path(), 3);
        let shapes = &reopened.cells["TOP"].shapes;
        assert_eq!(shapes.len(), 4);
        assert_eq!((shapes[2].layer, shapes[2].datatype), (7, 3));
        assert_eq!(
            shapes[2].geometry,
            Geometry::Path {
                points: vec![(150, 50), (300, 50), (300, 150)],
                width: ds::draw::DEFAULT_PATH_WIDTH_DBU,
            }
        );
        assert_eq!(
            shapes[3].geometry,
            Geometry::Path {
                points: vec![(150, 250), (250, 250)],
                width: 30,
            }
        );
    }

    #[gpui_kit::test]
    fn draw_polygon_needs_three_points_and_closes_implicitly(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("layout-layer-7-3", cx);
            enter_draw_tool(window, cx, "draw-tool-polygon");

            click_layout_dbu(window, cx, &layout, (150, 50));
            click_layout_dbu(window, cx, &layout, (300, 50));
            // Finishing with two points is an error, not a commit; the
            // points stay collected so the gesture can be completed.
            window.press("enter", cx);
            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(error.contains("at least 3"), "unexpected error: {error}");
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );

            click_layout_dbu(window, cx, &layout, (200, 150));
            double_click_layout_dbu(window, cx, &layout, (200, 150));
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
        })
        .unwrap();

        let reopened = stored_layout(root.path(), 2);
        let added = reopened.cells["TOP"].shapes.last().expect("drawn shape");
        assert_eq!((added.layer, added.datatype), (7, 3));
        // Exactly the three clicked vertices: no repeated closing point.
        assert_eq!(
            added.geometry,
            Geometry::Polygon(vec![(150, 50), (300, 50), (200, 150)])
        );
    }

    #[gpui_kit::test]
    fn draw_via_places_a_square_on_the_active_layer(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("layout-layer-7-3", cx);
            enter_draw_tool(window, cx, "draw-tool-via");
            click_layout_dbu(window, cx, &layout, (250, 100));
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
        })
        .unwrap();

        let reopened = stored_layout(root.path(), 2);
        assert_eq!(reopened.cells["TOP"].shapes.len(), 3);
        let added = reopened.cells["TOP"].shapes.last().expect("drawn via");
        assert_eq!((added.layer, added.datatype), (7, 3));
        assert_eq!(
            added.geometry,
            Geometry::Rectangle(LayoutRect::new(200, 50, 300, 150).unwrap()),
            "a {} dbu square centred on the click",
            ds::draw::VIA_SIZE_DBU
        );
    }

    #[gpui_kit::test]
    fn draw_stale_revision_is_rejected_without_overwriting(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();

        // The workbench reads revision 1 first...
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        // ...then another writer advances the file behind its back.
        let (mut external, revision) = LayoutStore::open(root.path(), "chip").expect("open");
        assert_eq!(revision, 1);
        external
            .cells
            .get_mut("TOP")
            .unwrap()
            .shapes
            .push(rectangle(9, 0, 0, 0, 10, 10));
        assert_eq!(LayoutStore::save_at(root.path(), 1, &external).unwrap(), 2);

        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("layout-layer-7-3", cx);
            enter_draw_tool(window, cx, "draw-tool-via");
            click_layout_dbu(window, cx, &layout, (250, 100));

            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(
                error.contains("revision conflict: expected 1, current 2"),
                "unexpected error: {error}"
            );
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );
        })
        .unwrap();

        // The newer file on disk was not overwritten by the rejected via.
        let on_disk = stored_layout(root.path(), 2);
        assert_eq!(on_disk.cells["TOP"].shapes.len(), 3);
        assert!(
            !on_disk.cells["TOP"]
                .shapes
                .iter()
                .any(|shape| shape.geometry
                    == Geometry::Rectangle(LayoutRect::new(200, 50, 300, 150).unwrap())),
            "the rejected via must not reach the disk"
        );
    }

    // --- PCell placement on the layout canvas (Place mode) ---

    #[gpui_kit::test]
    fn pcell_nmos_click_places_one_revision_with_ghost_preview(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The palette lists every registry built-in, with the parameter
            // fields for the MOSFET cell.
            assert!(window.find("pcell-palette").visible());
            for id in [
                "pcell-nmos",
                "pcell-pmos",
                "pcell-resistor",
                "pcell-capacitor",
            ] {
                assert!(window.find(id).visible(), "{id}");
            }
            type_into(window, cx, "pcell-w", "2u");
            type_into(window, cx, "pcell-l", "1u");
            type_into(window, cx, "pcell-fingers", "1");

            // Selecting the cell arms placement and enters Place mode.
            window.click("pcell-nmos", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Place"));
            let armed = window
                .find("pcell-armed")
                .value()
                .expect("armed label")
                .to_string();
            assert!(armed.contains("nmos"), "{armed}");

            // The ghost preview paints the generated bounds at the snapped
            // cursor before anything is committed.
            let hover = draw_window_point(window, &layout, (150, 50));
            mouse_move_at(window, cx, hover, false);
            assert!(
                window.find("pcell-preview").visible(),
                "the PCell ghost preview paints at the cursor"
            );
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );

            click_layout_dbu(window, cx, &layout, (150, 50));
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
        })
        .unwrap();

        // Exactly one revision advance, verified from disk: the generated
        // nmos cell merged in and one instance of it sits at the snapped
        // click origin in TOP.
        let reopened = stored_layout(root.path(), 2);
        let instances = &reopened.cells["TOP"].instances;
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].name, "M1");
        assert_eq!(instances[0].cell, "nmos");
        assert_eq!(instances[0].origin, (150, 50));
        assert_eq!(instances[0].transform, icstudio_project::Transform::R0);

        // w=2u (2000 dbu), l=1u (1000 dbu), fingers=1: diff 1, poly 1,
        // contact 3 (two regions + gate), metal1 3, from the structural
        // package layers (diff 900/0, poly 901/0, contact 68/16, metal 68/20).
        let shapes = &reopened.cells["nmos"].shapes;
        assert_eq!(shapes.len(), 8);
        let count = |layer: u16, datatype: u16| {
            shapes
                .iter()
                .filter(|shape| shape.layer == layer && shape.datatype == datatype)
                .count()
        };
        assert_eq!(count(900, 0), 1, "diffusion");
        assert_eq!(count(901, 0), 1, "poly finger");
        assert_eq!(count(68, 16), 3, "contacts");
        assert_eq!(count(68, 20), 3, "metal1");
        assert_eq!(
            shapes[0].geometry,
            Geometry::Rectangle(LayoutRect::new(0, 1000, 5000, 3000).unwrap()),
            "diffusion spans the device"
        );
        assert_eq!(
            shapes[1].geometry,
            Geometry::Rectangle(LayoutRect::new(2000, 0, 3000, 4000).unwrap()),
            "the single poly finger crosses it"
        );
    }

    #[gpui_kit::test]
    fn pcell_invalid_parameter_commits_nothing(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            type_into(window, cx, "pcell-w", "abc");
            window.click("pcell-nmos", cx);
            click_layout_dbu(window, cx, &layout, (150, 50));

            // The PCell ABI error surfaces by name and nothing is committed.
            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(error.contains("parameter 'w'"), "unexpected error: {error}");
            assert!(error.contains("nmos"), "unexpected error: {error}");
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );
        })
        .unwrap();

        let reopened = stored_layout(root.path(), 1);
        assert!(!reopened.cells.contains_key("nmos"));
        assert!(reopened.cells["TOP"].instances.is_empty());
    }

    #[gpui_kit::test]
    fn pcell_cell_name_collision_is_rejected_without_a_revision(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_draw_fixture();
        let layout = draw_fixture_layout();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            type_into(window, cx, "pcell-w", "2u");
            type_into(window, cx, "pcell-l", "1u");
            type_into(window, cx, "pcell-fingers", "1");
            window.click("pcell-nmos", cx);
            click_layout_dbu(window, cx, &layout, (150, 50));
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );

            // Still armed: placing the same generated cell again collides on
            // its name (never a silent rename) and advances nothing.
            click_layout_dbu(window, cx, &layout, (250, 50));
            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(error.contains("collision"), "unexpected error: {error}");
            assert!(error.contains("'nmos'"), "unexpected error: {error}");
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
        })
        .unwrap();

        let reopened = stored_layout(root.path(), 2);
        assert_eq!(reopened.cells["TOP"].instances.len(), 1);
        assert_eq!(reopened.cells["TOP"].instances[0].origin, (150, 50));
    }

    // --- Editable symbol through the revision-checked store ---

    /// Two pins (A input, Y output/inverted) and one outline rectangle.
    fn fixture_symbol() -> Symbol {
        Symbol::new("inv_sym")
            .expect("symbol")
            .with_pin(
                SymbolPin::new("A", PinDirection::Input, (0, 0), 100, PinShape::Line).expect("A"),
            )
            .expect("add A")
            .with_pin(
                SymbolPin::new(
                    "Y",
                    PinDirection::Output,
                    (0, -100),
                    100,
                    PinShape::Inverted,
                )
                .expect("Y"),
            )
            .expect("add Y")
            .with_shape(SymbolShape::Rect {
                a: (150, -150),
                b: (250, 50),
                filled: false,
            })
            .expect("rect")
    }

    /// Saves the symbol fixture at revision 1 and returns its temp root.
    fn root_with_symbol_fixture() -> TempRoot {
        let root = TempRoot::new();
        let saved = SymbolStore::save(root.path(), 0, &fixture_symbol()).expect("save symbol");
        assert_eq!(saved.revision(), 1);
        root
    }

    fn stored_symbol(root: &Path, expected_revision: u64) -> Symbol {
        let symbol = SymbolStore::open(root, "inv_sym").expect("reopen symbol");
        assert_eq!(
            symbol.revision(),
            expected_revision,
            "durable revision after reopen"
        );
        symbol
    }

    #[gpui_kit::test]
    fn opens_symbol_from_the_store_and_selects_pins_and_shapes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_symbol_fixture();
        let workbench = Workbench::open_symbol(root.path(), "inv_sym").expect("open symbol");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            // Pins are stubs with a direction glyph and a label; the
            // rectangle is a shape.
            assert!(window.find("symbol-pin-0").visible());
            assert!(window.find("symbol-pin-1").visible());
            assert_eq!(window.find("symbol-pin-label-0").value(), Some("A"));
            assert_eq!(window.find("symbol-pin-label-1").value(), Some("Y"));
            assert_eq!(window.find("symbol-pin-glyph-0").value(), Some("\u{2192}"));
            assert!(window.find("symbol-shape-0").visible());

            // Store identity in the inspector.
            assert_eq!(
                window.find("inspector-symbol-name").value(),
                Some("symbol: inv_sym")
            );
            assert_eq!(
                window.find("inspector-symbol-revision").value(),
                Some("revision: 1")
            );
            assert_eq!(
                window.find("inspector-symbol-store").value(),
                Some("store: inv_sym")
            );
            assert!(window.find("inspector-symbol-selection").visible());

            // Click a pin: it is selected and inspected.
            window.click("symbol-pin-0", cx);
            assert_eq!(
                window.find("inspector-symbol-pin-name").value(),
                Some("pin: A")
            );
            assert_eq!(
                window.find("inspector-symbol-pin-direction").value(),
                Some("direction: input")
            );
            assert_eq!(
                window.find("inspector-symbol-pin-position").value(),
                Some("position: (0, 0)")
            );
            assert_eq!(
                window.find("inspector-symbol-pin-length").value(),
                Some("length: 100")
            );
            assert_eq!(
                window.find("inspector-symbol-pin-shape").value(),
                Some("shape: line")
            );

            // Click the rectangle: shape details replace the pin details.
            window.click("symbol-shape-0", cx);
            let shape = window
                .find("inspector-symbol-shape")
                .value()
                .expect("shape label")
                .to_string();
            assert!(
                shape.starts_with("shape: rect (150,-150)-(250,50)"),
                "{shape}"
            );
        })
        .unwrap();
        // Opening and selecting do not change the stored revision.
        stored_symbol(root.path(), 1);
    }

    #[gpui_kit::test]
    fn adds_moves_and_removes_a_pin_through_the_store(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_symbol_fixture();
        let workbench = Workbench::open_symbol(root.path(), "inv_sym").expect("open symbol");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // The first frame created the form states; the second paints them.
            window.render_frame(cx);

            type_into(window, cx, "symbol-pin-name", "B");
            type_into(window, cx, "symbol-pin-direction", "input");
            type_into(window, cx, "symbol-pin-x", "100");
            type_into(window, cx, "symbol-pin-y", "100");
            window.click("symbol-add-pin", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-symbol-revision").value(),
                Some("revision: 2")
            );
            let added = stored_symbol(root.path(), 2);
            assert_eq!(added.pins()[2].name(), "B");
            assert_eq!(added.pins()[2].position(), (100, 100));

            // Select the new pin and move it by (+50, -50).
            window.render_frame(cx);
            window.click("symbol-pin-2", cx);
            type_into(window, cx, "symbol-move-dx", "50");
            type_into(window, cx, "symbol-move-dy", "-50");
            window.click("symbol-move-pin", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-symbol-revision").value(),
                Some("revision: 3")
            );
            assert_eq!(
                stored_symbol(root.path(), 3).pins()[2].position(),
                (150, 50)
            );

            // Remove the selected pin again.
            window.click("symbol-remove-pin", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-symbol-revision").value(),
                Some("revision: 4")
            );
            let removed = stored_symbol(root.path(), 4);
            assert_eq!(removed.pins().len(), 2);
            assert!(!removed.pins().iter().any(|pin| pin.name() == "B"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn adds_and_removes_a_rectangle_shape(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_symbol_fixture();
        let workbench = Workbench::open_symbol(root.path(), "inv_sym").expect("open symbol");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            type_into(window, cx, "symbol-rect-x1", "-50");
            type_into(window, cx, "symbol-rect-y1", "-200");
            type_into(window, cx, "symbol-rect-x2", "100");
            type_into(window, cx, "symbol-rect-y2", "-100");
            window.click("symbol-add-rect", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-symbol-revision").value(),
                Some("revision: 2")
            );
            let added = stored_symbol(root.path(), 2);
            assert_eq!(added.graphics().len(), 2);
            assert_eq!(
                added.graphics()[1],
                SymbolShape::Rect {
                    a: (-50, -200),
                    b: (100, -100),
                    filled: false,
                }
            );

            // Select the new shape on the canvas and remove it.
            window.render_frame(cx);
            window.click("symbol-shape-1", cx);
            window.click("symbol-remove-shape", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-symbol-revision").value(),
                Some("revision: 3")
            );
            assert_eq!(stored_symbol(root.path(), 3).graphics().len(), 1);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn stale_symbol_revision_is_rejected_without_overwriting_the_newer_file(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let root = root_with_symbol_fixture();

        // The workbench reads revision 1 first...
        let workbench = Workbench::open_symbol(root.path(), "inv_sym").expect("open symbol");

        // ...then another writer advances the file behind its back.
        let external = SymbolPatch::new(vec![
            SymbolPatchOp::move_pin("A", (50, 0)).expect("external op"),
        ])
        .apply(&SymbolStore::open(root.path(), "inv_sym").expect("open"))
        .expect("external patch");
        let bumped = SymbolStore::save(root.path(), 1, &external).expect("external save");
        assert_eq!(bumped.revision(), 2);

        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("symbol-pin-0", cx);
            type_into(window, cx, "symbol-move-dx", "100");
            type_into(window, cx, "symbol-move-dy", "0");
            window.click("symbol-move-pin", cx);

            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(
                error.contains("revision conflict: expected 1, current 2"),
                "unexpected error: {error}"
            );
            // In-memory state did not advance.
            assert_eq!(
                window.find("inspector-symbol-revision").value(),
                Some("revision: 1")
            );
            assert_eq!(
                window.find("inspector-symbol-pin-position").value(),
                Some("position: (0, 0)")
            );

            // The newer file on disk was not overwritten.
            let on_disk = stored_symbol(root.path(), 2);
            assert_eq!(on_disk.pins()[0].position(), (50, 0));
        })
        .unwrap();
    }

    /// Stores the symbol fixture and a schematic with one subcircuit
    /// instance `X1` of it carrying `terminals`.
    fn root_with_binding_fixture(terminals: Vec<String>) -> TempRoot {
        let root = TempRoot::new();
        SymbolStore::save(root.path(), 0, &fixture_symbol()).expect("save symbol");
        let schematic = Schematic::new("amp")
            .expect("schematic")
            .with_instance(Instance::subcircuit("X1", "inv_sym", terminals).expect("X1 instance"))
            .expect("add X1");
        SchematicStore::save(root.path(), 0, &schematic).expect("save schematic");
        root
    }

    #[gpui_kit::test]
    fn binds_symbol_pins_to_the_selected_instance(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_binding_fixture(vec!["in".to_string(), "out".to_string()]);
        let workbench = Workbench::open_schematic(root.path(), "amp")
            .expect("open schematic")
            .with_symbol(root.path(), "inv_sym")
            .expect("open symbol");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Both canvases render: the schematic instance and the symbol.
            assert!(window.find("schematic-instance-X1").visible());
            assert!(window.find("symbol-pin-0").visible());

            window.click("schematic-instance-X1", cx);
            window.click("symbol-bind", cx);

            assert!(window.try_find("inspector-binding-error").is_none());
            assert_eq!(
                window.find("inspector-binding-summary").value(),
                Some("binding: 2 pin(s)")
            );
            assert_eq!(
                window.find("inspector-binding-0").value(),
                Some("A \u{2192} in")
            );
            assert_eq!(
                window.find("inspector-binding-1").value(),
                Some("Y \u{2192} out")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn binding_mismatch_reports_the_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_binding_fixture(vec![
            "in".to_string(),
            "out".to_string(),
            "extra".to_string(),
        ]);
        let workbench = Workbench::open_schematic(root.path(), "amp")
            .expect("open schematic")
            .with_symbol(root.path(), "inv_sym")
            .expect("open symbol");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("schematic-instance-X1", cx);
            window.click("symbol-bind", cx);

            let error = window
                .find("inspector-binding-error")
                .value()
                .expect("binding error label")
                .to_string();
            assert!(
                error.contains("has 3 terminals but symbol 'inv_sym' has 2 pins"),
                "unexpected error: {error}"
            );
            assert!(window.try_find("inspector-binding-summary").is_none());
        })
        .unwrap();
    }

    // --- DRC marker browser over persisted reports ---

    use icstudio_drc::{DrcReport, LayerSpec, RuleDeck, RuleKind, Violation};

    /// Writes a report where the MCP gateway persists it and returns the run id.
    fn persist_drc_report(root: &Path, report: &DrcReport) -> String {
        let run_id = format!("{}-drc-00000000", report.layout);
        let directory = root.join(".icstudio/drc").join(&run_id);
        std::fs::create_dir_all(&directory).expect("create DRC report directory");
        std::fs::write(directory.join("report.json"), report.to_json())
            .expect("write persisted DRC report");
        run_id
    }

    /// Runs the native DRC engine over the stored `chip` fixture.
    ///
    /// Sorted violations: LEAF.WIDTH on the placed LEAF rectangle, then
    /// M1.WIDTH on the TOP rectangle.
    fn seeded_report(root: &Path) -> (DrcReport, String) {
        let (layout, _) = LayoutStore::open(root, "chip").expect("open layout");
        let deck = RuleDeck::compile(
            "ICSTUDIO_DRC\t1\n\
layer\tM1\t1\t0\nlayer\tLEAF\t10\t2\n\
rule\tM1.WIDTH\tmin_width\tM1\t250\n\
rule\tLEAF.WIDTH\tmin_width\tLEAF\t50\n",
        )
        .expect("compile deck");
        let report = icstudio_drc::run(&layout, &deck).expect("run DRC");
        assert_eq!(report.violations.len(), 2, "{report:?}");
        let run_id = persist_drc_report(root, &report);
        (report, run_id)
    }

    #[gpui_kit::test]
    fn drc_marker_browser_lists_and_highlights_a_persisted_report(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let (report, run_id) = seeded_report(root.path());

        // The stored layout and the persisted report open together.
        let mut workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        workbench
            .load_drc_report(root.path(), &run_id)
            .expect("load DRC report");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            // One row per violation: rule, cell, and marker bbox.
            let first = report.violations[0].clone();
            let second = report.violations[1].clone();
            assert_eq!(first.rule, "LEAF.WIDTH");
            assert_eq!(second.rule, "M1.WIDTH");
            let row0 = window.find("drc-marker-row-0");
            assert!(row0.visible());
            assert_eq!(row0.role(), Some(Role::ListItem));
            assert_eq!(row0.selected(), Some(false));
            let label0 = row0.label().expect("row 0 label").to_string();
            assert!(label0.contains("LEAF.WIDTH"), "{label0}");
            assert!(label0.contains("LEAF"), "{label0}");
            assert!(label0.contains("[400,100]..[460,140]"), "{label0}");
            let label1 = window
                .find("drc-marker-row-1")
                .label()
                .expect("row 1 label")
                .to_string();
            assert!(label1.contains("M1.WIDTH"), "{label1}");
            assert!(label1.contains("TOP"), "{label1}");
            assert!(label1.contains("[100,100]..[300,200]"), "{label1}");

            // Every listed marker is also overlaid on the canvas.
            assert!(window.find("drc-marker-overlay-0").visible());
            assert!(window.find("drc-marker-overlay-1").visible());
            assert_eq!(window.find("drc-marker-overlay-1").selected(), Some(false));

            // Clicking a row selects it on the canvas and in the inspector.
            window.click("drc-marker-row-1", cx);
            assert_eq!(window.find("drc-marker-row-1").selected(), Some(true));
            assert_eq!(window.find("drc-marker-row-0").selected(), Some(false));
            assert_eq!(window.find("drc-marker-overlay-1").selected(), Some(true));
            assert_eq!(window.find("drc-marker-overlay-0").selected(), Some(false));
            assert_eq!(
                window.find("inspector-drc-run").value(),
                Some(format!("DRC run: {run_id}").as_str())
            );
            assert_eq!(
                window.find("inspector-drc-rule").value(),
                Some("rule: M1.WIDTH")
            );
            assert_eq!(
                window.find("inspector-drc-kind").value(),
                Some("kind: min_width")
            );
            assert_eq!(window.find("inspector-drc-cell").value(), Some("cell: TOP"));
            assert_eq!(
                window.find("inspector-drc-marker").value(),
                Some("marker: [100,100]..[300,200]")
            );
            assert_eq!(
                window.find("inspector-drc-layers").value(),
                Some("layers: M1 (1/0)")
            );
            let message = window
                .find("inspector-drc-message")
                .value()
                .expect("message label")
                .to_string();
            assert!(message.contains("min_width"), "{message}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn drc_marker_list_renders_without_a_layout(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        let deck =
            RuleDeck::compile("ICSTUDIO_DRC\t1\nlayer\tM1\t1\t0\nrule\tW\tmin_width\tM1\t500\n")
                .expect("compile deck");
        let report = icstudio_drc::run(&fixture_layout(), &deck).expect("run DRC");
        assert!(!report.violations.is_empty());
        let run_id = persist_drc_report(root.path(), &report);

        let workbench = Workbench::open_drc_report(root.path(), &run_id).expect("open report");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            // The list renders...
            assert!(window.find("drc-marker-row-0").visible());
            // ...while the canvas explains there is nothing to overlay.
            let empty = window
                .find("drc-canvas-empty")
                .value()
                .expect("empty canvas label")
                .to_string();
            assert!(empty.contains("no layout is open"), "{empty}");
            assert!(window.try_find("drc-marker-overlay-0").is_none());

            // Selection still works and reaches the inspector.
            window.click("drc-marker-row-0", cx);
            assert_eq!(window.find("drc-marker-row-0").selected(), Some(true));
            assert!(window.find("inspector-drc-rule").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn drc_marker_list_is_capped_and_says_so(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        let violations = (0..205)
            .map(|index| Violation {
                rule: "W".to_string(),
                kind: RuleKind::MinWidth,
                layers: vec![LayerSpec {
                    name: "M1".to_string(),
                    layer: 1,
                    datatype: 0,
                }],
                marker: LayoutRect::new(i64::from(index), 0, i64::from(index) + 1, 1).unwrap(),
                cell: "TOP".to_string(),
                message: "min_width".to_string(),
            })
            .collect();
        let report = DrcReport {
            layout: "many".to_string(),
            violations,
            checked_rules: 1,
            checked_shapes: 205,
        };
        let run_id = persist_drc_report(root.path(), &report);
        let workbench = Workbench::open_drc_report(root.path(), &run_id).expect("open report");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("drc-marker-row-199").is_some());
            assert!(window.try_find("drc-marker-row-200").is_none());
            assert_eq!(
                window.find("drc-marker-cap").value(),
                Some("showing first 200 of 205 markers")
            );
        })
        .unwrap();
    }

    // --- Undo/redo through the durable layout history ---

    #[gpui_kit::test]
    fn layout_edits_can_be_undone_and_redone(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Move the TOP rectangle: revision 2.
            window.click("layout-shape-0", cx);
            type_into(window, cx, "move-dx", "5");
            type_into(window, cx, "move-dy", "-5");
            window.click("move-selected", cx);
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );

            // Undo restores the original geometry at revision 3.
            window.click("undo-layout", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 3")
            );
            assert_eq!(
                stored_layout(root.path(), 3).cells["TOP"].shapes[0].geometry,
                Geometry::Rectangle(LayoutRect::new(100, 100, 300, 200).unwrap())
            );

            // Redo re-applies it at revision 4.
            window.click("redo-layout", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 4")
            );
            assert_eq!(
                stored_layout(root.path(), 4).cells["TOP"].shapes[0].geometry,
                Geometry::Rectangle(LayoutRect::new(105, 95, 305, 195).unwrap())
            );

            // Undo back to the baseline (revision 5), then fail visibly: the
            // stack is empty and the revision does not move.
            window.click("undo-layout", cx);
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 5")
            );
            window.click("undo-layout", cx);
            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(error.contains("nothing to undo"), "{error}");
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 5")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn stale_layout_undo_is_rejected_without_overwriting_the_newer_file(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        // The workbench reads revision 1 first...
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        // ...then another writer advances the file behind its back.
        let (mut external, revision) = LayoutStore::open(root.path(), "chip").expect("open");
        assert_eq!(revision, 1);
        external
            .cells
            .get_mut("TOP")
            .unwrap()
            .shapes
            .push(rectangle(7, 0, 500, 500, 520, 520));
        assert_eq!(LayoutStore::save_at(root.path(), 1, &external).unwrap(), 2);

        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("undo-layout", cx);

            let error = window
                .find("inspector-error")
                .value()
                .expect("error label")
                .to_string();
            assert!(
                error.contains("revision conflict: expected 1, current 2"),
                "unexpected error: {error}"
            );
            // In-memory state did not advance and the newer file survived.
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 1")
            );
            assert_eq!(LayoutStore::revision(root.path(), "chip").unwrap(), 2);
        })
        .unwrap();
    }

    // --- Cross-probing between the schematic and layout views ---

    /// Layout whose LEAF instance is named after the net `out`.
    fn cross_probe_layout() -> Layout {
        let leaf = LayoutCell {
            name: "LEAF".to_string(),
            shapes: vec![rectangle(10, 0, 0, 0, 40, 40)],
            instances: Vec::new(),
        };
        let top = LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![rectangle(1, 0, 100, 100, 140, 140)],
            instances: vec![LayoutInstance {
                name: "out".to_string(),
                cell: "LEAF".to_string(),
                origin: (300, 100),
                transform: Transform::R0,
            }],
        };
        let mut cells = BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        Layout {
            name: "cross".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    /// Two resistors sharing the net `out` that the layout also names.
    fn cross_probe_schematic() -> Schematic {
        use icstudio_schematic::DeviceKind;
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "10k",
        )
        .expect("R1");
        let r2 = Instance::primitive(
            "R2",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "20k",
        )
        .expect("R2");
        Schematic::new("probe")
            .expect("schematic")
            .with_instance(r1)
            .expect("add R1")
            .with_instance(r2)
            .expect("add R2")
    }

    #[gpui_kit::test]
    fn cross_probing_highlights_matching_objects_in_both_views(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        LayoutStore::save_at(root.path(), 0, &cross_probe_layout()).expect("save layout");
        let mut workbench = Workbench::open_layout(root.path(), "cross").expect("open layout");
        workbench.install_schematic(root.path(), "probe", cross_probe_schematic());
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            // Selecting schematic instance R1 highlights the layout shapes
            // under the instance named after its net `out`.
            window.click("schematic-instance-R1", cx);
            let highlighted = window
                .find("layout-shape-1")
                .label()
                .expect("shape label")
                .to_string();
            assert!(highlighted.contains("cross-probe"), "{highlighted}");
            let plain = window
                .find("layout-shape-0")
                .label()
                .expect("shape label")
                .to_string();
            assert!(!plain.contains("cross-probe"), "{plain}");
            let text = window
                .find("inspector-cross-probe")
                .value()
                .expect("cross-probe label")
                .to_string();
            assert!(text.contains("out"), "{text}");
            assert!(text.contains("1 layout shape(s)"), "{text}");

            // Selecting the layout shape highlights both schematic instances
            // sharing the net `out`.
            window.click("layout-shape-1", cx);
            let r1 = window
                .find("schematic-instance-R1")
                .label()
                .expect("R1 label")
                .to_string();
            let r2 = window
                .find("schematic-instance-R2")
                .label()
                .expect("R2 label")
                .to_string();
            assert!(r1.contains("cross-probe"), "{r1}");
            assert!(r2.contains("cross-probe"), "{r2}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn layout_shape_cross_reference_opens_the_matched_schematic_instance(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        LayoutStore::save_at(root.path(), 0, &cross_probe_layout()).expect("save layout");
        let mut workbench = Workbench::open_layout(root.path(), "cross").expect("open layout");
        workbench.install_schematic(root.path(), "probe", cross_probe_schematic());
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Selecting the layout shape under the instance named `out`
            // cross-references both schematic instances on that net, with
            // their terminal nets from the open schematic.
            window.click("layout-shape-1", cx);
            assert_eq!(
                window.find("inspector-cross-ref-R1").value(),
                Some("R1: out, gnd")
            );
            assert_eq!(
                window.find("inspector-cross-ref-R2").value(),
                Some("R2: out, gnd")
            );
            assert_eq!(
                window.find("inspector-cross-ref-open-R1").label(),
                Some("Open in schematic")
            );

            // The button switches to the schematic canvas with R1 selected,
            // every R1 pin pin-selected (highlighted) and R1 cross-probed.
            window.click("inspector-cross-ref-open-R1", cx);
            window.render_frame(cx);
            assert_eq!(window.find("schematic-instance-R1").selected(), Some(true));
            assert_eq!(window.find("schematic-instance-R2").selected(), Some(false));
            let r1 = window
                .find("schematic-instance-R1")
                .label()
                .expect("R1 label")
                .to_string();
            assert!(r1.contains("cross-probe"), "{r1}");
            assert_eq!(window.find("schematic-pin-R1-0").selected(), Some(true));
            assert_eq!(window.find("schematic-pin-R1-1").selected(), Some(true));
            assert_eq!(window.find("schematic-pin-R2-0").selected(), Some(false));

            // The schematic canvas is now active: a mode change lands on it,
            // and returning to the layout restores the layout's own mode.
            window.click("mode-move", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Move"));
            window.click("layout-shape-0", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Select"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn layout_instance_cross_reference_opens_the_matched_schematic_instance(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        LayoutStore::save_at(root.path(), 0, &cross_probe_layout()).expect("save layout");
        let mut workbench = Workbench::open_layout(root.path(), "cross").expect("open layout");
        workbench.install_schematic(root.path(), "probe", cross_probe_schematic());
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Top-level hierarchy mode: the same click selects the `out`
            // instance occurrence, which cross-references the same
            // schematic instances.
            window.click("hierarchy-mode-toggle", cx);
            window.click("layout-shape-1", cx);
            assert_eq!(
                window.find("inspector-layout-instance").value(),
                Some("instance: out")
            );
            assert_eq!(
                window.find("inspector-cross-ref-R2").value(),
                Some("R2: out, gnd")
            );

            window.click("inspector-cross-ref-open-R2", cx);
            window.render_frame(cx);
            assert_eq!(window.find("schematic-instance-R2").selected(), Some(true));
            assert_eq!(window.find("schematic-pin-R2-0").selected(), Some(true));
            assert_eq!(window.find("schematic-pin-R2-1").selected(), Some(true));
            assert_eq!(window.find("schematic-pin-R1-0").selected(), Some(false));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn layout_selection_without_a_match_says_so_in_the_inspector(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        LayoutStore::save_at(root.path(), 0, &cross_probe_layout()).expect("save layout");
        let mut workbench = Workbench::open_layout(root.path(), "cross").expect("open layout");
        workbench.install_schematic(root.path(), "probe", cross_probe_schematic());
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The top-cell shape's only label is `TOP`, which no schematic
            // instance name or terminal net shares.
            window.click("layout-shape-0", cx);
            assert_eq!(
                window.find("inspector-cross-ref-nomatch").value(),
                Some("no matching schematic instance")
            );
            assert!(window.try_find("inspector-cross-ref-none").is_none());
            assert!(window.try_find("inspector-cross-ref-open-R1").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn layout_selection_without_an_open_schematic_says_so_in_the_inspector(
        cx: &mut TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        LayoutStore::save_at(root.path(), 0, &cross_probe_layout()).expect("save layout");
        let workbench = Workbench::open_layout(root.path(), "cross").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("layout-shape-1", cx);
            assert_eq!(
                window.find("inspector-cross-ref-none").value(),
                Some("no schematic open")
            );
            assert!(window.try_find("inspector-cross-ref-nomatch").is_none());
            assert!(window.try_find("inspector-cross-ref-open-R1").is_none());
        })
        .unwrap();
    }

    /// Layout whose LEAF holds three rectangles under the instance named
    /// after the net `out`, so probing `out` has three flight-line anchors.
    fn flight_layout() -> Layout {
        let leaf = LayoutCell {
            name: "LEAF".to_string(),
            shapes: vec![
                rectangle(10, 0, 0, 0, 40, 40),
                rectangle(10, 0, 100, 0, 140, 40),
                rectangle(10, 0, 200, 0, 240, 40),
            ],
            instances: Vec::new(),
        };
        let top = LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![rectangle(1, 0, 0, 200, 40, 240)],
            instances: vec![LayoutInstance {
                name: "out".to_string(),
                cell: "LEAF".to_string(),
                origin: (300, 100),
                transform: Transform::R0,
            }],
        };
        let mut cells = BTreeMap::new();
        cells.insert("LEAF".to_string(), leaf);
        cells.insert("TOP".to_string(), top);
        Layout {
            name: "flight".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    #[gpui_kit::test]
    fn probed_net_shows_flight_lines_and_clearing_hides_them(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        LayoutStore::save_at(root.path(), 0, &flight_layout()).expect("save layout");
        let mut workbench = Workbench::open_layout(root.path(), "flight").expect("open layout");
        workbench.install_schematic(root.path(), "probe", cross_probe_schematic());
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Nothing probed yet: no flight lines on the layout canvas.
            assert!(window.try_find("flight-line-0-0").is_none());
            assert!(window.try_find("flight-line-1-0").is_none());

            // Probing R1's `out` pin (Probe mode) pins net `out`, so the
            // layout canvas flies between the three LEAF shape centres:
            // two chain segments, dashed from the first centre.
            window.click("mode-probe", cx);
            window.click("schematic-pin-R1-0", cx);
            window.render_frame(cx);
            let first = window.find("flight-line-0-0");
            assert!(first.visible());
            let label = first.label().expect("flight dash label").to_string();
            assert!(label.contains("flight line out"), "{label}");
            assert!(window.find("flight-line-0-1").visible());
            assert!(window.find("flight-line-1-0").visible());

            // Clearing the probe (legend "Clear all") hides every dash.
            window.click("highlight-clear-all", cx);
            window.render_frame(cx);
            assert!(window.try_find("flight-line-0-0").is_none());
            assert!(window.try_find("flight-line-1-0").is_none());
        })
        .unwrap();
    }

    // --- Design system and direct manipulation ---

    /// Opens an editable amp fixture and returns its temp root and window.
    fn editable_window(cx: &mut TestAppContext) -> (TempRoot, gpui_kit::AnyWindowHandle) {
        cx.update(gpui_kit::init);
        let root = root_with_fixture();
        let workbench = Workbench::open_schematic(root.path(), "amp").expect("open schematic");
        let (window, _content) = open_workbench(cx, workbench);
        (root, window)
    }

    /// Saves `schematic` in a fresh temp project and opens it in a window.
    fn schematic_window(
        cx: &mut TestAppContext,
        schematic: Schematic,
    ) -> (TempRoot, gpui_kit::AnyWindowHandle) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        SchematicStore::save(root.path(), 0, &schematic).expect("save schematic");
        let workbench =
            Workbench::open_schematic(root.path(), schematic.name()).expect("open schematic");
        let (window, _content) = open_workbench(cx, workbench);
        (root, window)
    }

    /// M1 (d,g,s,b) beside R1 and R2, which share `out` on their first pin.
    fn merge_fixture() -> Schematic {
        let m1 = Instance::primitive(
            "M1",
            DeviceKind::Mosfet,
            vec!["d".into(), "g".into(), "s".into(), "b".into()],
            "nmos",
        )
        .expect("M1");
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "1k",
        )
        .expect("R1");
        let r2 = Instance::primitive(
            "R2",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "2k",
        )
        .expect("R2");
        Schematic::new("merge")
            .expect("schematic")
            .with_instance(m1)
            .expect("add M1")
            .with_instance(r1)
            .expect("add R1")
            .with_instance(r2)
            .expect("add R2")
    }

    /// Zoom percentage shown in the status bar.
    fn zoom_percent(window: &Window) -> u32 {
        window
            .find("status-zoom")
            .value()
            .expect("zoom figure")
            .trim_start_matches("zoom ")
            .trim_end_matches('%')
            .parse()
            .expect("numeric zoom")
    }

    #[gpui_kit::test]
    fn mode_transitions_and_escape_unwind(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            assert_eq!(window.find("status-mode").value(), Some("mode: Select"));
            assert_eq!(
                window.find("status-mode-hint").value(),
                Some("click selects, drag bands, double-click labels")
            );

            window.click("mode-wire", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Wire"));
            assert_eq!(
                window.find("status-mode-hint").value(),
                Some("click or drag from a pin to a second pin")
            );

            window.click("mode-measure", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Measure"));

            // Esc unwinds the tool back to Select.
            window.press("escape", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Select"));
        })
        .unwrap();
    }

    #[test]
    fn shortcut_labels_follow_the_platform() {
        assert_eq!(platform_shortcut("K", false, true), "\u{2318}K");
        assert_eq!(platform_shortcut("K", false, false), "Ctrl+K");
        assert_eq!(platform_shortcut("Z", true, true), "\u{21E7}\u{2318}Z");
        assert_eq!(
            platform_shortcut("Z", true, false),
            "Ctrl+Shift+Z",
            "Linux and Windows spell out both modifiers"
        );
    }

    #[gpui_kit::test]
    fn dock_controls_meet_the_minimum_pointer_target(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let bounds = window.find("dock-collapse-left").bounds();
            assert!(
                bounds.size.width >= px(24.0) && bounds.size.height >= px(24.0),
                "dock control is smaller than 24 px: {bounds:?}"
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn error_banner_is_dismissible_and_clears_when_the_next_action_starts(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Focus the shell (a mode chip does) so key presses dispatch.
            window.click("mode-select", cx);

            // Delete with nothing selected records an error.
            window.press("delete", cx);
            assert!(window.find("inspector-error").visible());
            window.click("inspector-error-dismiss", cx);
            assert!(window.try_find("inspector-error").is_none());

            // A later unrelated action clears the previous message instead of
            // leaving it through the whole session.
            window.press("delete", cx);
            assert!(window.find("inspector-error").visible());
            window.click("mode-measure", cx);
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn toolbar_actions_are_disabled_when_they_cannot_run(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_workbench(cx, Workbench::new(None, None));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find("toolbar-undo").disabled(), Some(true));
            assert_eq!(window.find("toolbar-redo").disabled(), Some(true));
            assert_eq!(window.find("toolbar-simulate").disabled(), Some(true));
            assert_eq!(window.find("palette-r").disabled(), Some(true));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn toolbar_history_buttons_follow_layout_history(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("toolbar-undo").disabled(),
                Some(true),
                "a freshly opened layout has no earlier state"
            );

            // Moving a shape records one history entry.
            window.click("layout-shape-0", cx);
            window.click("mode-move", cx);
            window.press("right", cx);
            // Enabled buttons do not expose a disabled flag at all.
            assert_ne!(window.find("toolbar-undo").disabled(), Some(true));
            assert_eq!(window.find("toolbar-redo").disabled(), Some(true));

            window.click("toolbar-undo", cx);
            assert_eq!(window.find("toolbar-undo").disabled(), Some(true));
            assert_ne!(window.find("toolbar-redo").disabled(), Some(true));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn opening_a_project_from_the_picker_loads_the_snapshot(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        std::fs::create_dir_all(root.path().join(".icstudio")).expect("state directory");
        std::fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../oracle/project/expected-final.icst"),
            root.path().join(".icstudio/project.icst"),
        )
        .expect("copy project snapshot");
        SchematicStore::save(root.path(), 0, &stored_fixture()).expect("save schematic");
        let manifest = icstudio_results::RunManifest {
            run_id: "run1".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 8,
            analysis: "op".to_string(),
            input_hash: "picker".to_string(),
            solver: "icstudio-reference".to_string(),
            solver_version: "0.1.0".to_string(),
        };
        let results = icstudio_results::ResultSet::new(
            manifest,
            [icstudio_results::Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0],
                values: vec![0.0, 1.0],
            }],
        )
        .expect("result set");
        icstudio_results::ResultStore::save(&root.path().join(".icstudio/results/run1"), &results)
            .expect("save results");

        let (window, content) = open_workbench(cx, Workbench::new(None, None));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            type_into(
                window,
                cx,
                "open-project-path",
                root.path().to_str().expect("UTF-8 root"),
            );
            window.click("open-project-apply", cx);
            window.render_frame(cx);

            let stored = content.read(cx).stored.clone();
            assert_eq!(stored.schematics, ["amp"], "stored designs: {stored:?}");

            let workbench = content.read(cx);
            assert!(workbench.snapshot.is_some(), "project snapshot loaded");
            assert_eq!(workbench.project_root.as_deref(), Some(root.path()));
            assert!(window.find("hierarchy-counts").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn hierarchy_lists_and_opens_stored_designs(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        std::fs::create_dir_all(root.path().join(".icstudio")).expect("state directory");
        std::fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../oracle/project/expected-final.icst"),
            root.path().join(".icstudio/project.icst"),
        )
        .expect("copy project snapshot");
        SchematicStore::save(root.path(), 0, &stored_fixture()).expect("save schematic");
        let manifest = icstudio_results::RunManifest {
            run_id: "run1".to_string(),
            project_id: "0123456789abcdef0123456789abcdef".to_string(),
            project_revision: 8,
            analysis: "op".to_string(),
            input_hash: "picker".to_string(),
            solver: "icstudio-reference".to_string(),
            solver_version: "0.1.0".to_string(),
        };
        let results = icstudio_results::ResultSet::new(
            manifest,
            [icstudio_results::Signal {
                name: "v(out)".to_string(),
                unit: "V".to_string(),
                axis: vec![0.0, 1.0],
                values: vec![0.0, 1.0],
            }],
        )
        .expect("result set");
        icstudio_results::ResultStore::save(&root.path().join(".icstudio/results/run1"), &results)
            .expect("save results");

        let workbench = Workbench::open(root.path()).expect("open project");
        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Both stores are listed by name beside the project DB tree.
            assert!(window.find("hierarchy-stored-counts").visible());
            assert!(window.find("hierarchy-schematic-amp-label").visible());
            assert!(window.find("hierarchy-results-run1-label").visible());

            // Opening the persisted result set shows the waveform and its
            // signal browser.
            window.click("hierarchy-results-run1-label", cx);
            assert!(window.find("waveform-plot").visible());
            assert!(window.find("waveform-signal-v(out)").visible());

            // Results activate the Signals tab; return to Hierarchy before
            // opening the stored schematic.
            window.click("sidebar-tab-hierarchy", cx);
            window.click("hierarchy-schematic-amp-label", cx);
            assert!(window.find("schematic-instance-M1").visible());
            assert!(window.find("schematic-instance-R1").visible());
        })
        .unwrap();
    }

    /// Temp project with the oracle hierarchy (`analog/inverter/schematic`
    /// among others) and the stored `amp` schematic fixture.
    fn view_link_root() -> TempRoot {
        let root = TempRoot::new();
        std::fs::create_dir_all(root.path().join(".icstudio")).expect("state directory");
        std::fs::copy(
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../oracle/project/expected-final.icst"),
            root.path().join(".icstudio/project.icst"),
        )
        .expect("copy project snapshot");
        SchematicStore::save(root.path(), 0, &stored_fixture()).expect("save schematic");
        root
    }

    /// Writes a schematic link for `analog/inverter/schematic` through
    /// `ViewLinks` directly, as the persisted file the panel consumes.
    fn write_view_link(root: &Path) {
        let snapshot = icstudio_project::ProjectStore::open_snapshot(root).expect("snapshot");
        let mut links = icstudio_project::ViewLinks::new();
        links
            .link(
                &snapshot,
                "analog",
                "inverter",
                "schematic",
                icstudio_project::ViewLink::new(icstudio_project::LinkKind::Schematic, "amp")
                    .expect("view link"),
            )
            .expect("store view link");
        icstudio_project::ViewLinks::save(root, &links).expect("save view links");
    }

    #[gpui_kit::test]
    fn hierarchy_shows_view_link_and_opens_linked_schematic(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = view_link_root();
        write_view_link(root.path());

        // Opening the project loads the links written beside it.
        let workbench = Workbench::open(root.path()).expect("open project");
        assert_eq!(
            workbench
                .view_links
                .get("analog", "inverter", "schematic")
                .map(|link| (link.kind, link.name.as_str())),
            Some((LinkKind::Schematic, "amp"))
        );
        assert_eq!(workbench.view_link_error, None);

        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The flat stored-design listing still works beside the tree.
            assert!(window.find("hierarchy-schematic-amp-label").visible());

            // The linked design is shown under its view, with Unlink.
            let linked = window.find("hierarchy-view-link-analog/inverter/schematic-label");
            assert!(linked.visible());
            assert_eq!(linked.value(), Some("schematic amp"));
            assert!(
                window
                    .find("hierarchy-view-unlink-analog/inverter/schematic")
                    .visible()
            );
            assert!(window.try_find("hierarchy-view-links-error").is_none());

            // Clicking the linked row opens that design's editor.
            window.click("hierarchy-view-link-analog/inverter/schematic-label", cx);
            assert!(window.find("schematic-instance-M1").visible());
            assert!(window.find("schematic-instance-R1").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn hierarchy_link_current_design_persists_and_unlink_clears(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = view_link_root();

        // A missing links file means no links and no error.
        let workbench = Workbench::open(root.path()).expect("open project");
        assert!(workbench.view_links.is_empty());
        assert_eq!(workbench.view_link_error, None);

        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            assert!(
                window
                    .try_find("hierarchy-view-link-analog/inverter/schematic-label")
                    .is_none()
            );

            // Selecting the view alone offers no link control: no design
            // is open yet.
            window.click("hierarchy-view-analog/inverter/schematic", cx);
            assert!(window.try_find("hierarchy-link-current-design").is_none());

            // Opening the stored schematic (selection kept) arms the
            // control for the still-selected view.
            window.click("hierarchy-schematic-amp-label", cx);
            assert!(window.find("schematic-instance-M1").visible());
            assert!(window.find("hierarchy-link-current-design").visible());
            assert_eq!(
                window.find("hierarchy-link-current-design-name").value(),
                Some("current: schematic amp")
            );

            // Linking commits in memory and on disk, atomically through
            // `ViewLinks::save`.
            window.click("hierarchy-link-current-design", cx);
            window.render_frame(cx);
            let linked = window.find("hierarchy-view-link-analog/inverter/schematic-label");
            assert!(linked.visible());
            assert_eq!(linked.value(), Some("schematic amp"));
            assert!(window.try_find("hierarchy-view-links-error").is_none());
            let loaded = icstudio_project::ViewLinks::load(root.path()).expect("load links");
            assert_eq!(
                loaded
                    .get("analog", "inverter", "schematic")
                    .map(|link| link.name.as_str()),
                Some("amp")
            );

            // Unlink clears the row and the persisted file.
            window.click("hierarchy-view-unlink-analog/inverter/schematic", cx);
            window.render_frame(cx);
            assert!(
                window
                    .try_find("hierarchy-view-link-analog/inverter/schematic-label")
                    .is_none()
            );
            let loaded = icstudio_project::ViewLinks::load(root.path()).expect("load links");
            assert!(loaded.is_empty());
        })
        .unwrap();

        // Reopening verifies the unlink persisted; the earlier link was
        // verified on disk inside the window above.
        let reopened = Workbench::open(root.path()).expect("reopen project");
        assert!(reopened.view_links.is_empty());
        assert_eq!(reopened.view_link_error, None);
    }

    #[gpui_kit::test]
    fn hierarchy_link_current_design_rejects_kind_mismatch(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = view_link_root();
        LayoutStore::save_at(root.path(), 0, &fixture_layout()).expect("save layout");

        let workbench = Workbench::open(root.path()).expect("open project");
        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The schematic view expects a schematic, but only the layout
            // is open.
            window.click("hierarchy-view-analog/inverter/schematic", cx);
            window.click("hierarchy-layout-chip-label", cx);
            assert!(window.find("layout-shape-0").visible());
            assert_eq!(
                window.find("hierarchy-link-current-design-name").value(),
                Some("current: layout chip")
            );

            window.click("hierarchy-link-current-design", cx);
            window.render_frame(cx);
            let error = window
                .find("hierarchy-view-links-error")
                .value()
                .expect("view-link error label")
                .to_string();
            assert!(
                error.contains("expects a schematic"),
                "unexpected error: {error}"
            );
            assert!(
                window
                    .try_find("hierarchy-view-link-analog/inverter/schematic-label")
                    .is_none()
            );
        })
        .unwrap();

        // The rejected link wrote nothing: memory and disk stay link-free.
        assert!(!icstudio_project::ViewLinks::file_path(root.path()).exists());
        let reopened = Workbench::open(root.path()).expect("reopen project");
        assert!(reopened.view_links.is_empty());
    }

    #[gpui_kit::test]
    fn hierarchy_corrupt_view_links_file_shows_error_and_still_renders(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = view_link_root();
        std::fs::write(
            icstudio_project::ViewLinks::file_path(root.path()),
            "not json",
        )
        .expect("corrupt links file");

        // Opening still succeeds; the panel surfaces the load error.
        let workbench = Workbench::open(root.path()).expect("open still succeeds");
        assert!(workbench.view_links.is_empty());
        assert!(
            workbench
                .view_link_error
                .as_deref()
                .is_some_and(|error| error.contains("invalid view-links JSON")),
            "{:?}",
            workbench.view_link_error
        );

        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The hierarchy tree and flat stored listing still render.
            assert!(window.find("hierarchy-counts").visible());
            assert!(
                window
                    .find("hierarchy-view-analog/inverter/schematic")
                    .visible()
            );
            assert!(window.find("hierarchy-schematic-amp-label").visible());
            assert!(
                window
                    .try_find("hierarchy-view-link-analog/inverter/schematic-label")
                    .is_none()
            );

            let error = window
                .find("hierarchy-view-links-error")
                .value()
                .expect("view-link error label")
                .to_string();
            assert!(error.contains("invalid view-links JSON"), "{error}");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn hierarchy_project_picker_loads_view_links(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = view_link_root();
        write_view_link(root.path());

        let (window, _content) = open_workbench(cx, Workbench::new(None, None));
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            type_into(
                window,
                cx,
                "open-project-path",
                root.path().to_str().expect("UTF-8 root"),
            );
            window.click("open-project-apply", cx);
            window.render_frame(cx);

            let linked = window.find("hierarchy-view-link-analog/inverter/schematic-label");
            assert!(linked.visible());
            assert_eq!(linked.value(), Some("schematic amp"));
            assert!(window.try_find("hierarchy-view-links-error").is_none());
        })
        .unwrap();
    }

    #[test]
    fn unlink_without_a_link_leaves_links_and_disk_untouched() {
        let root = view_link_root();
        let mut workbench = Workbench::open(root.path()).expect("open project");

        workbench.unlink_view("analog", "inverter", "schematic");

        assert!(workbench.view_links.is_empty());
        assert!(
            workbench
                .view_link_error
                .as_deref()
                .is_some_and(|error| error.contains("no view link")),
            "{:?}",
            workbench.view_link_error
        );
        assert!(!icstudio_project::ViewLinks::file_path(root.path()).exists());
    }

    #[gpui_kit::test]
    fn move_mode_repositions_and_persists_schematic_instances(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let before = window.find("schematic-instance-M1").bounds().origin;
            window.click("schematic-instance-M1", cx);
            window.click("mode-move", cx);
            window.press("right", cx);
            let after = window.find("schematic-instance-M1").bounds().origin;
            assert!(
                after.x > before.x,
                "instance moved right: {before:?} -> {after:?}"
            );
            assert_eq!(after.y, before.y);
        })
        .unwrap();

        // Store-backed moves persist into the IR through a set_position
        // patch: the stored schematic advances one revision and carries
        // the position one SCHEMATIC_GRID step right of the origin slot,
        // and no sidecar entry is left behind for M1.
        let stored = stored(root.path(), 2);
        assert_eq!(stored.position("M1"), Some((SCHEMATIC_GRID, 0)));
        let placements = crate::placement::load(root.path(), "amp").expect("placement sidecar");
        assert_eq!(placements.get("M1"), None);
        // A fresh open applies the stored IR position to the scene.
        let reopened = Workbench::open_schematic(root.path(), "amp").expect("reopen");
        let scene = &reopened.schematic.as_ref().expect("canvas").scene;
        assert_eq!(
            scene.instance("M1").expect("M1").rect().x,
            crate::schematic_scene::MARGIN + SCHEMATIC_GRID as f32
        );
    }

    #[test]
    fn move_mode_uses_the_sidecar_for_ephemeral_schematics() {
        // No store session: the legacy sidecar path moves the in-memory
        // placement by one design-system grid step and leaves the
        // schematic itself (and its empty IR positions) untouched.
        let mut workbench = Workbench::new(None, None).with_schematic(stored_fixture());
        {
            let canvas = workbench.schematic.as_mut().expect("canvas");
            canvas.mode = CanvasMode::Move;
            canvas.select_only("M1");
        }
        workbench.nudge(1, 0);
        let canvas = workbench.schematic.as_ref().expect("canvas");
        assert!(canvas.session.is_none());
        let expected = ScenePoint::new(
            crate::schematic_scene::MARGIN + metrics.grid_step,
            crate::schematic_scene::MARGIN,
        );
        assert_eq!(canvas.placements.get("M1").copied(), Some(expected));
        assert_eq!(
            canvas.scene.instance("M1").expect("M1").rect().x,
            expected.x
        );
        assert_eq!(
            canvas.ephemeral.as_ref().expect("ephemeral").position("M1"),
            None
        );
        assert_eq!(workbench.last_error, None);
    }

    #[test]
    fn wire_gesture_creates_a_wire_on_ephemeral_schematics() {
        // No store session: the both-empty gesture applies the add_wire
        // patch to the in-memory schematic, without renaming terminals.
        let mut workbench = Workbench::new(None, None).with_schematic(wire_fixture());
        workbench.connect_pins(("R1".to_string(), 1), ("R2".to_string(), 0));
        let canvas = workbench.schematic.as_ref().expect("canvas");
        let ephemeral = canvas.ephemeral.as_ref().expect("ephemeral");
        assert_eq!(
            ephemeral.wires(),
            [Wire {
                from: PinRef {
                    instance: "R1".to_string(),
                    pin: 1,
                },
                to: PinRef {
                    instance: "R2".to_string(),
                    pin: 0,
                },
            }]
        );
        assert_eq!(ephemeral.instances()["R1"].terminals()[1], "");
        assert_eq!(canvas.scene.graphical_wires().len(), 1);
        assert_eq!(workbench.last_error, None);

        // Repeating the gesture is a duplicate wire: recorded, not applied.
        workbench.connect_pins(("R1".to_string(), 1), ("R2".to_string(), 0));
        let canvas = workbench.schematic.as_ref().expect("canvas");
        assert_eq!(
            canvas.ephemeral.as_ref().expect("ephemeral").wires().len(),
            1
        );
        assert!(
            workbench
                .last_error
                .as_deref()
                .is_some_and(|error| error.contains("duplicate wire")),
            "{:?}",
            workbench.last_error
        );
    }

    #[gpui_kit::test]
    fn symbol_palette_places_subcircuits_from_symbol_pins(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_symbol_fixture();
        SchematicStore::save(root.path(), 0, &stored_fixture()).expect("save schematic");
        let workbench = Workbench::open_schematic(root.path(), "amp").expect("open schematic");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            assert!(window.find("symbol-palette-inv_sym").visible());
            window.click("symbol-palette-inv_sym", cx);
            if let Some(error) = window.try_find("inspector-error") {
                panic!("place failed: {:?}", error.value());
            }
            assert!(window.find("schematic-instance-X1").visible());
        })
        .unwrap();

        let stored = SchematicStore::open(root.path(), "amp").expect("reopen schematic");
        let placed = &stored.instances()["X1"];
        assert_eq!(placed.master(), &Master::Subcircuit("inv_sym".to_string()));
        assert_eq!(placed.terminals(), ["X1_A", "X1_Y"]);
    }

    #[gpui_kit::test]
    fn layer_palette_toggles_shape_visibility_and_picks_the_draw_layer(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("layout-shape-0").visible());
            assert_eq!(
                window.find("layout-active-layer").value(),
                Some("active layer: none")
            );

            // Hiding layer 1/0 removes its TOP rectangle from the canvas.
            window.click("layout-layer-toggle-1-0", cx);
            assert!(window.try_find("layout-shape-0").is_none());
            window.click("layout-layer-toggle-1-0", cx);
            assert!(window.find("layout-shape-0").visible());

            // Picking a layer feeds the add-rectangle form.
            window.click("layout-layer-3-1", cx);
            assert_eq!(
                window.find("layout-active-layer").value(),
                Some("active layer: 3/1")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn signal_browser_controls_filter_the_plot(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = open_waveform_window(cx, analytic_waveform_results());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("waveform-legend-v(in)").visible());
            window.click("waveform-hide-all", cx);
            assert!(window.try_find("waveform-legend-v(in)").is_none());
            window.click("waveform-show-all", cx);
            assert!(window.find("waveform-legend-v(in)").visible());

            window.click("waveform-select-v(in)", cx);
            window.click("waveform-plot-only", cx);
            assert!(window.find("waveform-legend-v(in)").visible());
            assert!(window.try_find("waveform-legend-v(out)").is_none());
        })
        .unwrap();
    }

    #[test]
    fn layer_fields_prefer_typed_text_over_the_palette_pick() {
        assert_eq!(resolve_layer("layer", "", Some(3)), Ok(3));
        assert_eq!(resolve_layer("layer", "  ", Some(3)), Ok(3));
        assert_eq!(resolve_layer("layer", "7", Some(3)), Ok(7));
        assert!(resolve_layer("layer", "", None).is_err());
        assert!(resolve_layer("layer", "x", Some(3)).is_err());
    }

    #[gpui_kit::test]
    fn modes_are_owned_per_canvas(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        LayoutStore::save_at(root.path(), 0, &cross_probe_layout()).expect("save layout");
        let mut workbench = Workbench::open_layout(root.path(), "cross").expect("open layout");
        workbench.install_schematic(root.path(), "probe", cross_probe_schematic());
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Select"));

            // The layout canvas owns Move after it is clicked.
            window.click("layout-shape-0", cx);
            window.click("mode-move", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Move"));

            // The schematic keeps its own mode: still Select, then Wire.
            window.click("schematic-instance-R1", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Select"));
            window.click("mode-wire", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Wire"));

            // Returning to the layout restores its Move mode.
            window.click("layout-shape-0", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Move"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn modes_gate_pin_wiring(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Select mode: the same pin pair arms nothing and saves nothing.
            window.click("schematic-pin-M1-0", cx);
            window.click("schematic-pin-R1-0", cx);
            assert!(window.try_find("inspector-pending-pin").is_none());
            assert!(window.try_find("inspector-error").is_none());

            // Wire mode: the pair arms then connects through the patch path.
            window.click("mode-wire", cx);
            window.click("schematic-pin-M1-0", cx);
            assert!(window.find("inspector-pending-pin").visible());
            window.click("schematic-pin-R1-0", cx);
            assert!(window.try_find("inspector-pending-pin").is_none());
        })
        .unwrap();

        let stored = stored(root.path(), 2);
        assert_eq!(
            stored.instances()["R1"].terminals()[0],
            stored.instances()["M1"].terminals()[0]
        );
    }

    #[gpui_kit::test]
    fn bus_glyph_click_selects_all_bit_pins_and_pin_click_selects_one(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let x1 = Instance::subcircuit(
            "X1",
            "buscell",
            vec![
                "data[3]".to_string(),
                "data[2]".to_string(),
                "data[1]".to_string(),
                "data[0]".to_string(),
            ],
        )
        .expect("X1");
        let schematic = Schematic::new("busselect")
            .expect("schematic")
            .with_port("data[3:0]")
            .expect("port")
            .with_instance(x1)
            .expect("add X1");
        let workbench = Workbench::new(None, None).with_schematic(schematic);
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            let glyph = window.find("schematic-bus-glyph-0");
            assert!(glyph.visible());
            assert_eq!(glyph.selected(), Some(false));
            assert_eq!(
                window.find("schematic-bus-glyph-0-label").value(),
                Some("data[3:0]")
            );

            // Clicking the glyph pin-selects all four bit pins (and not
            // the instance itself).
            window.click("schematic-bus-glyph-0", cx);
            assert_eq!(window.find("schematic-bus-glyph-0").selected(), Some(true));
            for (index, pin_id) in [
                (0, "schematic-pin-X1-0"),
                (1, "schematic-pin-X1-1"),
                (2, "schematic-pin-X1-2"),
                (3, "schematic-pin-X1-3"),
            ] {
                assert_eq!(window.find(pin_id).selected(), Some(true), "pin {index}");
            }
            assert_eq!(window.find("schematic-instance-X1").selected(), Some(false));
            assert_eq!(
                window.find("inspector-selected-pins").value(),
                Some("selected: bus X1 data[3:0] (4 pins)")
            );

            // Clicking one bit pin pin-selects just that pin.
            window.click("schematic-pin-X1-2", cx);
            assert_eq!(window.find("schematic-bus-glyph-0").selected(), Some(false));
            assert_eq!(window.find("schematic-pin-X1-2").selected(), Some(true));
            assert_eq!(window.find("schematic-pin-X1-0").selected(), Some(false));
            assert_eq!(
                window.find("inspector-selected-pins").value(),
                Some("selected: pin X1.2 data[1]")
            );
        })
        .unwrap();
    }

    /// Two resistors whose second/first terminals are empty (wire-only),
    /// with a label on `out` and no wire yet.
    fn wire_fixture() -> Schematic {
        Schematic::new("wired")
            .expect("schematic")
            .with_port("in")
            .expect("port in")
            .with_port("out")
            .expect("port out")
            .with_instance(
                Instance::primitive(
                    "R1",
                    DeviceKind::Resistor,
                    vec!["in".into(), "".into()],
                    "1k",
                )
                .expect("R1"),
            )
            .expect("add R1")
            .with_instance(
                Instance::primitive(
                    "R2",
                    DeviceKind::Resistor,
                    vec!["".into(), "out".into()],
                    "2k",
                )
                .expect("R2"),
            )
            .expect("add R2")
            .with_label(icstudio_schematic::NetLabel {
                net: "out".to_string(),
                position: (200, 50),
            })
            .expect("label out")
    }

    #[gpui_kit::test]
    fn wire_mode_creates_a_wire_between_empty_terminals(cx: &mut TestAppContext) {
        let (root, window) = schematic_window(cx, wire_fixture());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            // The label renders as text carrying its net name.
            let label = window.find("schematic-label-0");
            assert!(label.visible());
            assert_eq!(label.value(), Some("out"));
            assert!(window.try_find("inspector-error").is_none());

            // Wire mode: the empty-terminal pair creates a graphical wire
            // through the patch path, with no net rename and no merge.
            window.click("mode-wire", cx);
            window.click("schematic-pin-R1-1", cx);
            assert!(window.find("inspector-pending-pin").visible());
            window.click("schematic-pin-R2-0", cx);
            assert!(window.try_find("inspector-pending-pin").is_none());
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();

        let stored = SchematicStore::open(root.path(), "wired").expect("reopen schematic");
        assert_eq!(stored.revision(), 2, "one revision-checked save");
        assert_eq!(
            stored.wires(),
            [Wire {
                from: PinRef {
                    instance: "R1".to_string(),
                    pin: 1,
                },
                to: PinRef {
                    instance: "R2".to_string(),
                    pin: 0,
                },
            }]
        );
        // No net rename: both terminals stay empty wire-only connectors.
        assert_eq!(stored.instances()["R1"].terminals()[1], "");
        assert_eq!(stored.instances()["R2"].terminals()[0], "");
        assert_eq!(stored.labels().len(), 1);
    }

    /// Dispatches one raw mouse-down at a window position through the
    /// same `PlatformInput` path gpui-kit's test helpers use, so a test
    /// can interleave events (such as Escape) inside a drag gesture.
    fn mouse_down_at(
        window: &mut Window,
        cx: &mut gpui_kit::App,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        click_count: usize,
    ) {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::MouseDownEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count,
                first_mouse: false,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    }

    /// Dispatches one raw mouse-move at a window position.
    fn mouse_move_at(
        window: &mut Window,
        cx: &mut gpui_kit::App,
        position: gpui_kit::Point<gpui_kit::Pixels>,
        pressed: bool,
    ) {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::MouseMoveEvent {
                position,
                pressed_button: pressed.then_some(MouseButton::Left),
                modifiers: Default::default(),
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    }

    /// Dispatches one raw mouse-up at a window position.
    fn mouse_up_at(
        window: &mut Window,
        cx: &mut gpui_kit::App,
        position: gpui_kit::Point<gpui_kit::Pixels>,
    ) {
        use gpui_kit::InputEvent as _;
        window.dispatch_event(
            gpui_kit::MouseUpEvent {
                button: MouseButton::Left,
                position,
                modifiers: Default::default(),
                click_count: 1,
            }
            .to_platform_input(),
            cx,
        );
        window.render_frame(cx);
    }

    #[gpui_kit::test]
    fn drag_move_instance_commits_one_set_position(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let before = window.find("schematic-instance-M1").bounds();
            window.click("mode-move", cx);
            let from = before.center();
            let to = point(from.x + px(200.0), from.y);
            window.drag(from, to, cx);
            let after = window.find("schematic-instance-M1").bounds();
            assert!(
                after.origin.x > before.origin.x,
                "drag preview/release moved the instance: {before:?} -> {after:?}"
            );
            assert_eq!(after.origin.y, before.origin.y);
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();

        // Exactly one revision-checked set_position commit: revision 1 -> 2,
        // on the 50-unit grid, one horizontal step right of the origin slot.
        let stored = stored(root.path(), 2);
        let position = stored.position("M1").expect("dragged IR position");
        assert_eq!(position.0 % SCHEMATIC_GRID, 0, "{position:?}");
        assert!(position.0 > 0, "{position:?}");
        assert_eq!(position.1, 0, "{position:?}");
        let placements = crate::placement::load(root.path(), "amp").expect("placement sidecar");
        assert_eq!(placements.get("M1"), None);
    }

    #[gpui_kit::test]
    fn escape_cancels_drag_move_without_a_revision_change(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let before = window.find("schematic-instance-M1").bounds();
            window.click("mode-move", cx);
            let from = before.center();
            let to = point(from.x + px(200.0), from.y);
            mouse_down_at(window, cx, from, 1);
            mouse_move_at(window, cx, to, true);
            let during = window.find("schematic-instance-M1").bounds();
            assert!(
                during.origin.x > before.origin.x,
                "live drag preview moved the instance: {before:?} -> {during:?}"
            );

            // Escape cancels the drag: the preview reverts and the
            // following release commits nothing.
            window.press("escape", cx);
            assert_eq!(
                window.find("schematic-instance-M1").bounds().origin,
                before.origin
            );
            mouse_up_at(window, cx, to);
            assert_eq!(
                window.find("schematic-instance-M1").bounds().origin,
                before.origin
            );
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();

        // No commit happened: the store is untouched at revision 1.
        let stored = stored(root.path(), 1);
        assert_eq!(stored.position("M1"), None);
    }

    #[gpui_kit::test]
    fn drag_wire_between_empty_terminals_creates_wire(cx: &mut TestAppContext) {
        let (root, window) = schematic_window(cx, wire_fixture());
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            // Press-drag-release from R1's empty pin to R2's empty pin
            // creates the graphical wire in one revision-checked save.
            window.click("mode-wire", cx);
            window.drag_to("schematic-pin-R1-1", "schematic-pin-R2-0", cx);
            assert!(window.try_find("wire-drag-preview").is_none());
            assert!(window.try_find("inspector-pending-pin").is_none());
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();

        let stored = SchematicStore::open(root.path(), "wired").expect("reopen schematic");
        assert_eq!(stored.revision(), 2, "one revision-checked save");
        assert_eq!(
            stored.wires(),
            [Wire {
                from: PinRef {
                    instance: "R1".to_string(),
                    pin: 1,
                },
                to: PinRef {
                    instance: "R2".to_string(),
                    pin: 0,
                },
            }]
        );
        assert_eq!(stored.instances()["R1"].terminals()[1], "");
        assert_eq!(stored.instances()["R2"].terminals()[0], "");
    }

    /// Double-clicks empty canvas near the grid's top-left corner, where
    /// the fitted scene never reaches, opening the label editor.
    fn double_click_empty_canvas(window: &mut Window, cx: &mut gpui_kit::App) {
        window.click_with_options(
            "canvas-grid",
            gpui_kit::test::ClickOptions::new()
                .with_offset(point(px(12.0), px(12.0)))
                .with_count(2),
            cx,
        );
    }

    #[gpui_kit::test]
    fn label_add_select_delete_round_trip_through_store(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Double-click empty canvas: the inline editor opens there.
            double_click_empty_canvas(window, cx);
            assert!(window.find("schematic-label-input").visible());

            // Enter commits through one add_label patch; the new label is
            // selected and shown in the inspector.
            window.input("out", cx);
            window.press("enter", cx);
            assert!(window.try_find("schematic-label-input").is_none());
            assert_eq!(window.find("schematic-label-0").value(), Some("out"));
            assert_eq!(window.find("schematic-label-hit-0").selected(), Some(true));
            assert_eq!(
                window.find("inspector-selected-label").value(),
                Some("label: out (Delete removes it)")
            );
            assert!(window.try_find("inspector-error").is_none());
            let stored = SchematicStore::open(root.path(), "amp").expect("reopen schematic");
            assert_eq!(stored.revision(), 2);
            assert_eq!(stored.labels().len(), 1);
            assert_eq!(stored.labels()[0].net, "out");

            // Clicking the label selects it (and focuses the shell);
            // Delete removes it through one remove_label patch.
            window.click("schematic-label-hit-0", cx);
            assert_eq!(window.find("schematic-label-hit-0").selected(), Some(true));
            window.press("delete", cx);
            assert!(window.try_find("schematic-label-hit-0").is_none());
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();

        let stored = stored(root.path(), 3);
        assert!(stored.labels().is_empty(), "{:?}", stored.labels());
    }

    #[gpui_kit::test]
    fn label_editor_escape_cancels_without_committing(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            double_click_empty_canvas(window, cx);
            assert!(window.find("schematic-label-input").visible());
            window.input("out", cx);
            window.press("escape", cx);
            assert!(window.try_find("schematic-label-input").is_none());
            assert!(window.try_find("schematic-label-hit-0").is_none());
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();

        let stored = stored(root.path(), 1);
        assert!(stored.labels().is_empty(), "{:?}", stored.labels());
    }

    #[gpui_kit::test]
    fn marquee_selects_only_in_select_mode(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let m1 = window.find("schematic-instance-M1").bounds();
            let r1 = window.find("schematic-instance-R1").bounds();
            let from = point(m1.origin.x - px(space.md), m1.origin.y - px(space.md));
            let to = point(
                r1.origin.x + r1.size.width + px(space.md),
                r1.origin.y + r1.size.height + px(space.md),
            );

            window.click("mode-wire", cx);
            window.drag(from, to, cx);
            assert_eq!(window.find("schematic-instance-M1").selected(), Some(false));

            window.click("mode-select", cx);
            window.drag(from, to, cx);
            assert_eq!(window.find("schematic-instance-M1").selected(), Some(true));
            assert_eq!(window.find("schematic-instance-R1").selected(), Some(true));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn measure_mode_reads_out_two_points(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("mode-measure", cx);
            window.click_at("canvas-grid", point(px(space.xxl), px(space.xxl)), cx);
            window.click_at(
                "canvas-grid",
                point(px(space.xxl * 4.0), px(space.xxl * 3.0)),
                cx,
            );

            let readout = window
                .find("measure-readout")
                .value()
                .expect("ruler readout")
                .to_string();
            assert!(readout.contains('\u{00d7}'), "{readout}");
            assert_eq!(
                window.find("status-measure").value(),
                Some(format!("measure: {readout}").as_str())
            );

            // Esc returns to Select and drops the ruler.
            window.press("escape", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Select"));
            assert!(window.try_find("measure-readout").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn command_palette_opens_filters_navigates_and_executes(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let fitted = zoom_percent(window);

            window.click("command-palette-toggle", cx);
            assert!(window.find("command-palette-sheet").visible());
            assert_eq!(
                window.find("command-palette-query").value(),
                Some("Type a command\u{2026}")
            );

            window.input("zoom", cx);
            assert_eq!(window.find("command-palette-query").value(), Some("zoom"));
            assert_eq!(window.find("palette-item-zoom-in").selected(), Some(true));
            window.press("down", cx);
            assert_eq!(window.find("palette-item-zoom-out").selected(), Some(true));
            window.press("down", cx);
            assert_eq!(window.find("palette-item-zoom-fit").selected(), Some(true));
            window.press("down", cx);
            assert_eq!(window.find("palette-item-zoom-in").selected(), Some(true));
            window.press("up", cx);
            assert_eq!(window.find("palette-item-zoom-fit").selected(), Some(true));

            // Enter runs the highlighted command through the shared dispatcher.
            window.press("enter", cx);
            assert!(window.try_find("command-palette-sheet").is_none());
            assert_eq!(
                window.find("status-zoom").value(),
                Some(format!("zoom {fitted}%").as_str())
            );

            // A query with no match shows the empty state; Esc closes.
            window.click("command-palette-toggle", cx);
            window.input("zzzzzz", cx);
            assert!(window.find("command-palette-empty").visible());
            window.press("escape", cx);
            assert!(window.try_find("command-palette-sheet").is_none());

            // The Ctrl/Cmd+K chord opens and closes it too.
            window.press("ctrl-k", cx);
            assert!(window.find("command-palette-sheet").visible());
            window.press("ctrl-k", cx);
            assert!(window.try_find("command-palette-sheet").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn palette_command_produces_the_same_effect_as_its_button(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let fitted = zoom_percent(window);

            window.click("zoom-in", cx);
            let by_button = zoom_percent(window);
            assert_ne!(by_button, fitted);
            window.click("zoom-fit", cx);
            assert_eq!(zoom_percent(window), fitted);

            window.click("command-palette-toggle", cx);
            window.input("zoom in", cx);
            window.press("enter", cx);
            assert_eq!(zoom_percent(window), by_button);
        })
        .unwrap();
    }

    // --- Hierarchy-aware selection and net highlighting ---

    #[gpui_kit::test]
    fn breadcrumb_updates_on_selection(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let snapshot = fixture_snapshot();

        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(ds::window::COMPACT.0), px(ds::window::COMPACT.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(Some(snapshot), None)),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("breadcrumb-empty").visible());

            window.click("hierarchy-view-analog/inverter/schematic", cx);
            assert_eq!(window.find("breadcrumb-0").value(), Some("analog"));
            assert_eq!(window.find("breadcrumb-1").value(), Some("inverter"));
            assert_eq!(window.find("breadcrumb-2").value(), Some("schematic"));

            window.click("hierarchy-cell-analog/inverter", cx);
            assert_eq!(window.find("breadcrumb-0").value(), Some("analog"));
            assert_eq!(window.find("breadcrumb-1").value(), Some("inverter"));
            assert!(window.try_find("breadcrumb-2").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn hierarchy_toggle_changes_the_resolved_selection(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Through (default): the click resolves to the leaf shape.
            assert_eq!(
                window.find("hierarchy-mode-toggle").label(),
                Some("Hierarchy selection: Through")
            );
            window.click("layout-shape-3", cx);
            assert_eq!(
                window.find("inspector-shape-cell").value(),
                Some("cell: TOP / LEAF")
            );

            // Top level: the same click resolves to the instance occurrence.
            window.click("hierarchy-mode-toggle", cx);
            assert_eq!(
                window.find("hierarchy-mode-toggle").label(),
                Some("Hierarchy selection: Top level")
            );
            window.click("layout-shape-3", cx);
            assert_eq!(
                window.find("inspector-layout-instance").value(),
                Some("instance: leaf")
            );
            assert_eq!(
                window.find("inspector-layout-instance-shapes").value(),
                Some("shapes: 1")
            );
            assert!(window.find("inspector-shape-none").visible());

            // Back to Through: the leaf shape is selected again.
            window.click("hierarchy-mode-toggle", cx);
            window.click("layout-shape-3", cx);
            assert_eq!(
                window.find("inspector-shape-cell").value(),
                Some("cell: TOP / LEAF")
            );
        })
        .unwrap();
    }

    /// Two exactly overlapping rectangles on different layers.
    fn overlapping_layout() -> Layout {
        let top = LayoutCell {
            name: "TOP".to_string(),
            shapes: vec![
                rectangle(1, 0, 0, 0, 100, 100),
                rectangle(2, 0, 0, 0, 100, 100),
            ],
            instances: Vec::new(),
        };
        let mut cells = BTreeMap::new();
        cells.insert("TOP".to_string(), top);
        Layout {
            name: "overlap".to_string(),
            dbu_in_meters: 1e-9,
            top: "TOP".to_string(),
            cells,
        }
    }

    #[gpui_kit::test]
    fn click_cycling_disambiguates_overlapping_shapes(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        LayoutStore::save_at(root.path(), 0, &overlapping_layout()).expect("save layout");
        let workbench = Workbench::open_layout(root.path(), "overlap").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The topmost shape wins the first click.
            window.click("layout-shape-1", cx);
            assert_eq!(
                window.find("inspector-shape-layer").value(),
                Some("layer: 2/0")
            );
            // Repeated clicks at the same point walk down the stack and wrap.
            window.click("layout-shape-1", cx);
            assert_eq!(
                window.find("inspector-shape-layer").value(),
                Some("layer: 1/0")
            );
            window.click("layout-shape-1", cx);
            assert_eq!(
                window.find("inspector-shape-layer").value(),
                Some("layer: 2/0")
            );
        })
        .unwrap();
    }

    /// R1/R2 share `out`; M1 touches neither `out` nor `gnd`.
    fn probe_schematic() -> Schematic {
        use icstudio_schematic::DeviceKind;
        let r1 = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "10k",
        )
        .expect("R1");
        let r2 = Instance::primitive(
            "R2",
            DeviceKind::Resistor,
            vec!["out".into(), "gnd".into()],
            "20k",
        )
        .expect("R2");
        let m1 = Instance::primitive(
            "M1",
            DeviceKind::Mosfet,
            vec!["vdd".into(), "drain".into(), "gate".into(), "bias".into()],
            "nmos",
        )
        .expect("M1");
        Schematic::new("probe")
            .expect("schematic")
            .with_instance(r1)
            .expect("add R1")
            .with_instance(r2)
            .expect("add R2")
            .with_instance(m1)
            .expect("add M1")
    }

    #[gpui_kit::test]
    fn probe_highlights_the_attached_net_and_dims_others(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(ds::window::WIDE.0), px(ds::window::WIDE.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None).with_schematic(probe_schematic())),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("mode-probe", cx);
            assert_eq!(window.find("status-mode").value(), Some("mode: Probe"));
            // Probing R1's first pin highlights net `out`.
            window.click("schematic-pin-R1-0", cx);
            assert_eq!(
                window.find("highlight-group-0").label(),
                Some("group 0: out")
            );
            assert_eq!(
                window.find("schematic-instance-R1").description(),
                Some("highlight group 0")
            );
            assert_eq!(
                window.find("schematic-instance-R2").description(),
                Some("highlight group 0")
            );
            // M1 is not on `out`, so it is dimmed.
            assert_eq!(
                window.find("schematic-instance-M1").description(),
                Some("dimmed")
            );

            // Number 2 moves the probed net to group 2.
            window.press("2", cx);
            assert_eq!(
                window.find("highlight-group-2").label(),
                Some("group 2: out")
            );
            assert_eq!(
                window.find("highlight-group-0").label(),
                Some("group 0: empty")
            );
            assert_eq!(
                window.find("schematic-instance-R1").description(),
                Some("highlight group 2")
            );

            // Pressing 2 again clears the group and the dimming.
            window.press("2", cx);
            assert_eq!(
                window.find("highlight-group-2").label(),
                Some("group 2: empty")
            );
            assert!(window.find("schematic-instance-R1").description().is_none());
            assert!(window.find("schematic-instance-M1").description().is_none());

            // Re-probe and clear everything from the legend.
            window.click("schematic-pin-R1-0", cx);
            window.click("highlight-clear-all", cx);
            assert_eq!(
                window.find("highlight-group-2").label(),
                Some("group 2: empty")
            );
            assert!(window.find("schematic-instance-M1").description().is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn highlight_links_across_schematic_and_layout(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        LayoutStore::save_at(root.path(), 0, &cross_probe_layout()).expect("save layout");
        let mut workbench = Workbench::open_layout(root.path(), "cross").expect("open layout");
        workbench.install_schematic(root.path(), "probe", cross_probe_schematic());
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("mode-probe", cx);
            window.click("schematic-pin-R1-0", cx);
            // The layout shape under the instance named `out` lights up...
            assert_eq!(
                window.find("layout-shape-1").description(),
                Some("highlight group 0")
            );
            // ...and the unrelated TOP rectangle is dimmed.
            assert_eq!(window.find("layout-shape-0").description(), Some("dimmed"));
            // The inspector reports the mapped objects in both views.
            let summary = window
                .find("highlight-summary-0")
                .value()
                .expect("highlight summary")
                .to_string();
            assert!(summary.contains("out"), "{summary}");
            assert!(summary.contains("schematic: 2 instance(s)"), "{summary}");
            assert!(summary.contains("layout: 1 shape(s)"), "{summary}");
        })
        .unwrap();
    }

    // --- Dockable panels, presets, and workspaces ---

    /// Creates a minimal on-disk project so `Workbench::open` can restore a
    /// workspace from the project root.
    fn project_root() -> TempRoot {
        let root = TempRoot::new();
        icstudio_project::ProjectStore::create(
            root.path(),
            "workspace-demo",
            ObjectId::new(0x1111_2222_3333_4444, 0x5555_6666_7777_8888),
        )
        .expect("create project");
        root
    }

    #[gpui_kit::test]
    fn preset_switching_changes_the_panel_layout(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Default (Hierarchy): the browser panels share the left dock.
            assert!(
                window
                    .within("dock-left")
                    .try_find("sidebar-tab-markers")
                    .is_some()
            );
            assert!(
                window
                    .within("dock-bottom")
                    .try_find("sidebar-tab-markers")
                    .is_none()
            );

            // Design: Markers moves to the bottom dock.
            window.click("menu-workspace", cx);
            window.click("menu-item-preset-design", cx);
            assert!(
                window
                    .within("dock-bottom")
                    .try_find("sidebar-tab-markers")
                    .is_some()
            );
            assert!(
                window
                    .within("dock-left")
                    .try_find("sidebar-tab-markers")
                    .is_none()
            );
            assert_eq!(
                window.find("workspace-activity").value(),
                Some("activity: Design")
            );

            // Verification: Signals joins the inspector in the right dock.
            window.click("menu-workspace", cx);
            window.click("menu-item-preset-verification", cx);
            assert!(
                window
                    .within("dock-right")
                    .try_find("sidebar-tab-signals")
                    .is_some()
            );

            // Reset returns to the default arrangement.
            window.click("menu-workspace", cx);
            window.click("menu-item-reset-layout", cx);
            assert!(
                window
                    .within("dock-left")
                    .try_find("sidebar-tab-hierarchy")
                    .is_some()
            );
            assert!(
                window
                    .within("dock-right")
                    .try_find("sidebar-tab-signals")
                    .is_none()
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn undock_dock_reorder_and_collapse_round_trip(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Collapse hides the active panel's content but keeps its tabs.
            assert!(window.find("sidebar-hierarchy-empty").visible());
            window.click("dock-collapse-left", cx);
            assert!(window.try_find("sidebar-hierarchy-empty").is_none());
            window.click("dock-collapse-left", cx);
            assert!(window.find("sidebar-hierarchy-empty").visible());

            // Reordering moves the active tab and keeps it active.
            let hierarchy_x = window.find("sidebar-tab-hierarchy").bounds().origin.x;
            window.click("dock-tab-next-left", cx);
            assert_eq!(window.find("sidebar-tab-hierarchy").selected(), Some(true));
            assert!(
                window.find("sidebar-tab-hierarchy").bounds().origin.x > hierarchy_x,
                "the active tab moved one slot right"
            );
            assert!(
                window.find("sidebar-tab-signals").bounds().origin.x
                    < window.find("sidebar-tab-hierarchy").bounds().origin.x,
                "the next tab moved ahead of the active one"
            );
            window.click("dock-tab-prev-left", cx);
            assert_eq!(
                window.find("sidebar-tab-hierarchy").bounds().origin.x,
                hierarchy_x
            );

            // Undock the active tab into the bottom dock...
            window.click("dock-undock-left", cx);
            assert!(
                window
                    .within("dock-bottom")
                    .try_find("sidebar-tab-hierarchy")
                    .is_some()
            );
            assert!(
                window
                    .within("dock-left")
                    .try_find("sidebar-tab-hierarchy")
                    .is_none()
            );
            // ...and dock it back home.
            window.click("dock-undock-bottom", cx);
            assert!(
                window
                    .within("dock-left")
                    .try_find("sidebar-tab-hierarchy")
                    .is_some()
            );
            assert!(
                window
                    .within("dock-bottom")
                    .try_find("sidebar-tab-hierarchy")
                    .is_none()
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn workspace_save_and_restore_round_trip_through_the_file(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = project_root();
        let workbench = Workbench::open(root.path()).expect("open project");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Apply the Waveform preset and save it under a name.
            window.click("menu-workspace", cx);
            window.click("menu-item-preset-waveform", cx);
            window.click("workspace-name", cx);
            window.input("wave review", cx);
            window.click("workspace-save", cx);
            assert!(window.try_find("workspace-error").is_none());
        })
        .unwrap();

        // The file holds the current layout and the named workspace.
        let file = crate::workspace::load(root.path())
            .expect("load workspace")
            .expect("workspace file exists");
        assert_eq!(file.current, Activity::Waveform.preset());
        assert!(file.saved.contains_key("wave review"), "{file:?}");
        assert_eq!(
            crate::workspace::workspace_path(root.path()),
            root.path().join(".icstudio").join("workspace.json")
        );

        // A fresh session restores the layout and the named workspaces.
        let restored = Workbench::open(root.path()).expect("reopen project");
        assert_eq!(restored.workspace, Activity::Waveform.preset());
        assert!(restored.saved_workspaces.contains_key("wave review"));
    }

    #[gpui_kit::test]
    fn corrupt_workspace_file_falls_back_to_the_default_with_an_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = project_root();
        std::fs::create_dir_all(root.path().join(".icstudio")).expect("state dir");
        std::fs::write(
            crate::workspace::workspace_path(root.path()),
            "{ this is not a workspace",
        )
        .expect("corrupt workspace");

        let workbench = Workbench::open(root.path()).expect("open still succeeds");
        assert_eq!(workbench.workspace, Workspace::default_layout());
        assert!(workbench.workspace_error.is_some());

        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            let error = window
                .find("workspace-error")
                .value()
                .expect("workspace error label")
                .to_string();
            assert!(error.contains("workspace"), "{error}");
            // The default arrangement is still usable.
            assert!(window.find("sidebar-tab-hierarchy").visible());
        })
        .unwrap();
    }

    // --- Display resources driving the LSW and canvas colours ---

    /// Fixture display file: entries for layers 1/0 and 10/2 of the chip
    /// fixture layout, deliberately none for 3/1 or 5/0.
    fn display_fixture_text() -> &'static str {
        "ICSTUDIO_DISPLAY\t1\n\
         layer\t1\t0\tmetal1:drawing\t255\t0\t128\tsolid\tfalse\t0\n\
         layer\t10\t2\tpoly:drawing\t1\t2\t3\tsolid\tfalse\t10\n"
    }

    fn write_display_file(root: &TempRoot, text: &str) -> PathBuf {
        let path = root.path().join("chip.display");
        std::fs::write(&path, text).expect("write display file");
        path
    }

    /// Colour of the draw-list primitive whose label ends with `suffix`.
    fn draw_list_color(list: &crate::draw_list::DrawList, suffix: &str) -> u32 {
        use crate::draw_list::DrawPrimitive;
        list.primitives()
            .iter()
            .find_map(|primitive| match primitive {
                DrawPrimitive::Rect { color, label, .. }
                | DrawPrimitive::Polygon { color, label, .. }
                | DrawPrimitive::Polyline { color, label, .. }
                    if label.ends_with(suffix) =>
                {
                    Some(*color)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no primitive labelled *{suffix}"))
    }

    #[gpui_kit::test]
    fn display_file_drives_lsw_labels_and_canvas_draw_list_colors(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let display_path = write_display_file(&root, display_fixture_text());
        let mut workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        workbench.open_display_resources(&display_path);
        assert_eq!(workbench.display_error, None);
        let loaded = workbench
            .display_resources
            .as_ref()
            .expect("display resources loaded");
        assert_eq!(loaded.get(1, 0).expect("1/0").color_rgb, (255, 0, 128));

        // Canvas colours, asserted through the draw list (gpui semantics
        // carry element ids, not pixels): matched pairs take the file
        // colour, unmatched pairs keep the token cycle.
        let scene = workbench.layout.as_ref().expect("layout").scene.clone();
        let list = crate::draw_list::layout_draw_list_with_display(
            &scene,
            workbench.display_resources.as_ref(),
        );
        assert_eq!(draw_list_color(&list, "1/0"), 0xff0080);
        assert_eq!(draw_list_color(&list, "10/2"), 0x010203);
        assert_eq!(
            draw_list_color(&list, "3/1"),
            crate::draw_list::layer_color(3, 1)
        );

        // The path is remembered in the workspace session state.
        let file = crate::workspace::load(root.path())
            .expect("load workspace")
            .expect("workspace file exists");
        assert_eq!(
            file.display_resources_path,
            Some(display_path.to_string_lossy().into_owned())
        );

        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            // LSW labels: file names for matched pairs, the synthesized
            // name for an unmatched pair.
            assert_eq!(
                window.find("layout-layer-1-0-label").value(),
                Some("metal1:drawing")
            );
            assert_eq!(
                window.find("layout-layer-10-2-label").value(),
                Some("poly:drawing")
            );
            assert_eq!(
                window.find("layout-layer-3-1-label").value(),
                Some("layer3:datatype1")
            );
            assert!(window.find("layout-shape-0").visible());
            assert!(window.try_find("layout-display-error").is_none());
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn corrupt_and_missing_display_files_keep_token_colors_with_an_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let corrupt_path = write_display_file(&root, "not a display file\n");
        let mut workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");

        workbench.open_display_resources(&corrupt_path);
        assert!(workbench.display_resources.is_none());
        let error = workbench.display_error.clone().expect("display error");
        assert!(error.contains("unsupported display header"), "{error}");
        assert_eq!(workbench.last_error.as_deref(), Some(error.as_str()));

        // A missing file afterwards: still no resources, still rendering.
        let missing_path = root.path().join("nope.display");
        workbench.open_display_resources(&missing_path);
        assert!(workbench.display_resources.is_none());
        let error = workbench.display_error.clone().expect("display error");
        assert!(error.contains("cannot read display resources"), "{error}");

        // Token colours and synthesized names are the fallback rendering.
        let scene = workbench.layout.as_ref().expect("layout").scene.clone();
        let list = crate::draw_list::layout_draw_list_with_display(
            &scene,
            workbench.display_resources.as_ref(),
        );
        assert_eq!(
            draw_list_color(&list, "1/0"),
            crate::draw_list::layer_color(1, 0)
        );
        // Neither failed load replaced the remembered path.
        if let Some(file) = crate::workspace::load(root.path()).expect("load workspace") {
            assert_eq!(file.display_resources_path, None);
        }

        let (window, _content) = open_workbench(cx, workbench);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let display_error = window
                .find("layout-display-error")
                .value()
                .expect("LSW display error label")
                .to_string();
            assert!(
                display_error.starts_with("error: cannot read display resources"),
                "{display_error}"
            );
            let inspector_error = window
                .find("inspector-error")
                .value()
                .expect("inspector error label")
                .to_string();
            assert!(inspector_error.starts_with("error: "), "{inspector_error}");
            assert_eq!(
                window.find("layout-layer-1-0-label").value(),
                Some("layer1:datatype0")
            );
            assert!(window.find("layout-shape-0").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn reopening_restores_the_loaded_display_resources(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let display_path = write_display_file(&root, display_fixture_text());
        {
            let mut workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
            workbench.open_display_resources(&display_path);
            assert!(workbench.display_resources.is_some());
        }

        // Reopening the workbench restores the remembered display file.
        let restored = Workbench::open_layout(root.path(), "chip").expect("reopen layout");
        assert_eq!(restored.display_path(), Some(display_path.as_path()));
        assert_eq!(restored.display_error, None);
        let loaded = restored.display_resources().expect("restored resources");
        assert_eq!(loaded.get(1, 0).expect("1/0").name, "metal1:drawing");
        assert_eq!(loaded.get(1, 0).expect("1/0").color_rgb, (255, 0, 128));
        assert_eq!(
            layer_color_with_display(restored.display_resources(), 1, 0),
            0xff0080
        );

        let (window, _content) = open_workbench(cx, restored);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("layout-layer-1-0-label").value(),
                Some("metal1:drawing")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn reopening_with_a_missing_display_file_falls_back_with_an_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let display_path = write_display_file(&root, display_fixture_text());
        {
            let mut workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
            workbench.open_display_resources(&display_path);
        }
        std::fs::remove_file(&display_path).expect("remove display file");

        let restored = Workbench::open_layout(root.path(), "chip").expect("reopen layout");
        assert!(restored.display_resources().is_none());
        // The remembered path survives, so fixing the file recovers it.
        assert_eq!(restored.display_path(), Some(display_path.as_path()));
        let error = restored.display_error.clone().expect("restore error");
        assert!(error.contains("cannot read display resources"), "{error}");
        assert_eq!(restored.last_error.as_deref(), Some(error.as_str()));

        let (window, _content) = open_workbench(cx, restored);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let display_error = window
                .find("layout-display-error")
                .value()
                .expect("LSW display error label")
                .to_string();
            assert!(
                display_error.starts_with("error: cannot read display resources"),
                "{display_error}"
            );
            assert_eq!(
                window.find("layout-layer-1-0-label").value(),
                Some("layer1:datatype0")
            );
            assert!(window.find("layout-shape-0").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn reopening_with_a_corrupt_display_file_falls_back_with_an_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let display_path = write_display_file(&root, display_fixture_text());
        {
            let mut workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
            workbench.open_display_resources(&display_path);
        }
        std::fs::write(&display_path, "garbage\n").expect("corrupt display file");

        let restored = Workbench::open_layout(root.path(), "chip").expect("reopen layout");
        assert!(restored.display_resources().is_none());
        let error = restored.display_error.clone().expect("restore error");
        assert!(error.contains("unsupported display header"), "{error}");
        assert_eq!(restored.last_error.as_deref(), Some(error.as_str()));
        assert_eq!(
            layer_color_with_display(restored.display_resources(), 1, 0),
            crate::draw_list::layer_color(1, 0)
        );

        let (window, _content) = open_workbench(cx, restored);
        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("layout-shape-0").visible());
            let display_error = window
                .find("layout-display-error")
                .value()
                .expect("LSW display error label")
                .to_string();
            assert!(
                display_error.starts_with("error: unsupported display header"),
                "{display_error}"
            );
        })
        .unwrap();
    }

    // --- Unified markers and the review findings panel ---

    use icstudio_connectivity::{ErcReport, ErcRule, ErcSeverity, ErcViolation};
    use icstudio_lvs::{LvsReport, Mismatch, MismatchKind};

    fn erc_fixture() -> ErcReport {
        ErcReport {
            violations: vec![
                ErcViolation {
                    rule: ErcRule::FloatingPin,
                    severity: ErcSeverity::Warning,
                    instances: vec!["R1".to_string()],
                    net: "out".to_string(),
                    message: "floating pin".to_string(),
                    marker: Some(icstudio_connectivity::Marker {
                        min_x: 0,
                        min_y: 0,
                        max_x: 5,
                        max_y: 5,
                    }),
                },
                ErcViolation {
                    rule: ErcRule::MultipleDrivers,
                    severity: ErcSeverity::Error,
                    instances: vec!["R1".to_string(), "R2".to_string()],
                    net: "vdd".to_string(),
                    message: "multiple drivers".to_string(),
                    marker: None,
                },
            ],
        }
    }

    fn lvs_fixture() -> LvsReport {
        LvsReport {
            layout: "TOP".to_string(),
            schematic: "amp".to_string(),
            matched: false,
            extracted_devices: 2,
            expected_devices: 3,
            matched_devices: 2,
            net_correspondence: BTreeMap::new(),
            device_correspondence: BTreeMap::new(),
            mismatches: vec![Mismatch::new(
                MismatchKind::MissingDevice,
                "M1 is missing in layout",
                None,
                Some("M1".to_string()),
            )],
        }
    }

    fn drc_fixture() -> DrcReport {
        DrcReport {
            layout: "TOP".to_string(),
            violations: vec![
                Violation {
                    rule: "M1.WIDTH".to_string(),
                    kind: RuleKind::MinWidth,
                    layers: vec![LayerSpec {
                        name: "M1".to_string(),
                        layer: 1,
                        datatype: 0,
                    }],
                    marker: LayoutRect::new(100, 100, 300, 200).unwrap(),
                    cell: "TOP".to_string(),
                    message: "min_width".to_string(),
                },
                Violation {
                    rule: "M2.SPACE".to_string(),
                    kind: RuleKind::MinSpacing,
                    layers: vec![LayerSpec {
                        name: "M2".to_string(),
                        layer: 2,
                        datatype: 0,
                    }],
                    marker: LayoutRect::new(400, 100, 460, 140).unwrap(),
                    cell: "TOP".to_string(),
                    message: "min_spacing".to_string(),
                },
            ],
            checked_rules: 2,
            checked_shapes: 2,
        }
    }

    /// A workbench with all three marker sources imported and no canvases.
    fn marker_window(cx: &mut TestAppContext) -> (TempRoot, gpui_kit::AnyWindowHandle) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        let run_id = persist_drc_report(root.path(), &drc_fixture());
        let mut workbench = Workbench::new(None, Some(root.path().to_path_buf()));
        workbench
            .load_drc_report(root.path(), &run_id)
            .expect("DRC report");
        workbench.load_erc_report(&erc_fixture(), "erc-1");
        workbench.load_lvs_report(&lvs_fixture(), "lvs-1");
        let (window, _content) = open_workbench(cx, workbench);
        (root, window)
    }

    #[gpui_kit::test]
    fn unified_marker_browser_imports_all_sources_and_filters(cx: &mut TestAppContext) {
        let (_root, window) = marker_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // 2 DRC + 2 ERC + 1 LVS.
            assert_eq!(window.find("marker-count").value(), Some("5 of 5 markers"));
            assert!(window.find("drc-marker-row-0").visible());
            let sources: Vec<String> = (0..5)
                .map(|index| {
                    window
                        .find(format!("drc-marker-row-{index}"))
                        .label()
                        .expect("row label")
                        .to_string()
                })
                .collect();
            assert!(
                sources.iter().any(|label| label.contains("ERC")),
                "{sources:?}"
            );
            assert!(
                sources.iter().any(|label| label.contains("LVS")),
                "{sources:?}"
            );

            // Filter by source...
            window.click("marker-source-erc", cx);
            assert_eq!(window.find("marker-count").value(), Some("2 of 5 markers"));
            window.click("marker-source-erc", cx);
            // ...and by severity (ERC has the only warning).
            window.click("marker-filter-warning", cx);
            assert_eq!(window.find("marker-count").value(), Some("1 of 5 markers"));
            window.click("marker-filter-all", cx);
            assert_eq!(window.find("marker-count").value(), Some("5 of 5 markers"));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn marker_next_prev_cycles_and_zoom_updates_the_canvas(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let mut workbench = Workbench::open_layout(root.path(), "chip").expect("layout");
        let (_, run_id) = seeded_report(root.path());
        workbench
            .load_drc_report(root.path(), &run_id)
            .expect("DRC report");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            let before = window.find("layout-shape-0").bounds();

            // Selecting the next marker zooms the layout onto it.
            window.click("marker-next", cx);
            assert!(window.find("inspector-drc-rule").visible());
            let after = window.find("layout-shape-0").bounds();
            assert!(
                after.origin != before.origin,
                "zoom must move the canvas: {before:?} -> {after:?}"
            );

            let first = window
                .find("inspector-drc-rule")
                .value()
                .expect("rule")
                .to_string();
            window.click("marker-next", cx);
            let second = window
                .find("inspector-drc-rule")
                .value()
                .expect("rule")
                .to_string();
            assert_ne!(first, second);
            // Previous wraps back to the first marker.
            window.click("marker-prev", cx);
            assert_eq!(
                window.find("inspector-drc-rule").value(),
                Some(first.as_str())
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn waiving_requires_a_reason_and_unwaive_restores(cx: &mut TestAppContext) {
        let (_root, window) = marker_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("drc-marker-row-0", cx);

            // A blank reason is rejected.
            window.click("marker-waive", cx);
            let error = window
                .find("inspector-error")
                .value()
                .expect("waiver error")
                .to_string();
            assert!(error.contains("reason"), "{error}");
            assert_eq!(window.find("marker-count").value(), Some("5 of 5 markers"));

            // A reason waives it and hides it from the active list.
            window.click("marker-waiver-reason", cx);
            window.input("accepted for now", cx);
            window.click("marker-waive", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-marker-waiver").value(),
                Some("waiver: accepted for now")
            );
            assert_eq!(window.find("marker-count").value(), Some("4 of 5 markers"));

            // Showing waived markers and unwaiving restores it.
            window.click("marker-filter-waived", cx);
            assert_eq!(window.find("marker-count").value(), Some("5 of 5 markers"));
            window.click("marker-unwaive", cx);
            window.click("marker-filter-waived", cx);
            assert_eq!(window.find("marker-count").value(), Some("5 of 5 markers"));
        })
        .unwrap();
    }

    const REVIEW_FIXTURE: &str = r#"{
  "findings": [
    {"severity": "error", "group": "Concurrency", "category": "bug",
     "path": "rust/foo.rs", "line": 12, "message": "lock held across await",
     "code": {"title": "await under lock", "body": "let guard = mutex.lock();"},
     "object": "out"},
    {"severity": "error", "group": "Concurrency", "category": "bug",
     "path": "rust/foo.rs", "line": 40, "message": "unbounded channel"},
    {"severity": "warning", "group": "Style", "path": "rust/bar.rs",
     "message": "long function"},
    {"severity": "info", "group": "Style", "path": "rust/bar.rs",
     "message": "naming"}
  ],
  "groups": ["Concurrency", "Style"]
}"#;

    #[gpui_kit::test]
    fn review_panel_filters_severity_path_and_diff_mode(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(ds::window::WIDE.0), px(ds::window::WIDE.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None).with_review(REVIEW_FIXTURE)),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("review-count").value(),
                Some("4 shown \u{00b7} 4 new \u{00b7} 0 ignored \u{00b7} 0 parked")
            );

            // Severity filter.
            window.click("review-filter-warning", cx);
            assert_eq!(
                window.find("review-finding-0").label(),
                Some("long function")
            );
            assert!(window.try_find("review-finding-1").is_none());
            window.click("review-filter-all", cx);

            // Path filter (applied from the input).
            window.click("review-path-filter", cx);
            window.input("bar", cx);
            window.click("review-path-apply", cx);
            assert_eq!(
                window.find("review-finding-0").label(),
                Some("long function")
            );
            assert!(window.try_find("review-finding-2").is_none());

            // Diff mode: baseline the artifact, then only new findings show.
            window.click("review-finding-0", cx);
            window.click("review-baseline", cx);
            window.click("review-filter-diff", cx);
            assert!(window.find("review-list-empty").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn review_selection_updates_the_canvas_and_issue_draft(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = TempRoot::new();
        icstudio_project::LayoutStore::save_at(root.path(), 0, &cross_probe_layout())
            .expect("save layout");
        let workbench = Workbench::open_layout(root.path(), "cross")
            .expect("layout")
            .with_review(REVIEW_FIXTURE);
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The first finding anchors the net `out`, which lights up the
            // layout shape under the instance named `out`.
            window.click("review-finding-0", cx);
            let shape = window
                .find("layout-shape-1")
                .label()
                .expect("shape label")
                .to_string();
            assert!(shape.contains("cross-probe"), "{shape}");
            assert_eq!(
                window.find("review-detail-path").value(),
                Some("path: rust/foo.rs:12")
            );
            assert_eq!(
                window.find("review-detail-severity").value(),
                Some("severity: Error")
            );
            let draft = window
                .find("review-issue-title")
                .value()
                .expect("issue title")
                .to_string();
            assert!(draft.contains("Concurrency"), "{draft}");
            assert!(window.find("review-issue-body").visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn review_bulk_dispositions_apply_to_the_group(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(ds::window::WIDE.0), px(ds::window::WIDE.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None).with_review(REVIEW_FIXTURE)),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Bulk-ignore every Concurrency finding.
            window.click("review-finding-0", cx);
            window.click("review-bulk-ignore", cx);
            assert_eq!(
                window.find("review-count").value(),
                Some("2 shown \u{00b7} 4 new \u{00b7} 2 ignored \u{00b7} 0 parked")
            );

            // Bulk-park the Style group: parked findings stay in the list.
            window.click("review-finding-0", cx);
            window.click("review-bulk-park", cx);
            assert_eq!(
                window.find("review-count").value(),
                Some("2 shown \u{00b7} 4 new \u{00b7} 2 ignored \u{00b7} 2 parked")
            );

            // Showing ignored findings brings them back for restoring.
            window.click("review-filter-ignored", cx);
            assert_eq!(
                window.find("review-count").value(),
                Some("4 shown \u{00b7} 4 new \u{00b7} 2 ignored \u{00b7} 2 parked")
            );
        })
        .unwrap();
    }

    // --- Staged multi-select inspector ---

    /// Selects M1 and R1 (shift-click) in an editable amp window.
    fn select_two(window: &mut Window, cx: &mut gpui_kit::App) {
        window.click("schematic-instance-M1", cx);
        window.click_with_modifiers(
            "schematic-instance-R1",
            gpui_kit::Modifiers {
                shift: true,
                ..Default::default()
            },
            cx,
        );
    }

    #[gpui_kit::test]
    fn multi_selection_shows_mixed_values_and_reverts(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            select_two(window, cx);

            // M1 (nmos, 4 terminals) and R1 (10k, 2 terminals) disagree.
            assert_eq!(
                window.find("multi-value-master").value(),
                Some("master: mixed")
            );
            assert_eq!(
                window.find("multi-value-model").value(),
                Some("model: mixed")
            );
            assert_eq!(
                window.find("multi-value-terminals").value(),
                Some("terminals: mixed")
            );
            assert_eq!(
                window.find("multi-status").value(),
                Some("2 schematic instances \u{00b7} 0 staged")
            );

            // Stage one field...
            window.click("multi-field-model", cx);
            window.input("nmos2", cx);
            window.click("multi-apply", cx);
            assert!(window.try_find("multi-error").is_none());

            // ...and the field is now shared, so staging the same text is no edit.
            assert_eq!(
                window.find("multi-value-model").value(),
                Some("model: nmos2")
            );

            // Revert restores the editor to "not staged".
            window.click("multi-field-model", cx);
            window.input("other", cx);
            window.click("multi-field-revert-model", cx);
            assert_eq!(
                window.find("multi-status").value(),
                Some("2 schematic instances \u{00b7} 0 staged")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn multi_apply_commits_exactly_one_revision(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            select_two(window, cx);
            window.click("multi-field-model", cx);
            window.input("nmos2", cx);
            window.click("multi-apply", cx);
            assert!(window.try_find("multi-error").is_none());
        })
        .unwrap();

        // Exactly one revision on disk, with both instances updated.
        let stored = stored(root.path(), 2);
        assert_eq!(stored.instances()["M1"].model_or_value(), "nmos2");
        assert_eq!(stored.instances()["R1"].model_or_value(), "nmos2");
        assert_eq!(stored.revision(), 2);
    }

    #[gpui_kit::test]
    fn multi_apply_to_all_updates_every_selected_object(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            select_two(window, cx);
            window.click("multi-field-model", cx);
            window.input("nmos4", cx);
            window.click("multi-field-apply-model", cx);
            assert!(window.try_find("multi-error").is_none());
        })
        .unwrap();

        let stored = stored(root.path(), 2);
        assert!(
            stored
                .instances()
                .values()
                .all(|instance| instance.model_or_value() == "nmos4"),
            "{:?}",
            stored.instances()
        );
    }

    #[gpui_kit::test]
    fn multi_apply_rejects_invalid_input(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            select_two(window, cx);
            window.click("multi-field-terminals", cx);
            window.input("a,,b", cx);
            window.click("multi-apply", cx);

            let error = window
                .find("multi-error")
                .value()
                .expect("validation error")
                .to_string();
            assert!(error.contains("empty entry"), "{error}");
            assert_eq!(
                window.find("multi-field-error-terminals").value(),
                Some("list has an empty entry")
            );
        })
        .unwrap();

        // Nothing reached the disk.
        let stored = stored(root.path(), 1);
        assert_eq!(stored.instances()["M1"].terminals(), ["d", "g", "s", "b"]);
    }

    #[gpui_kit::test]
    fn multi_apply_rejects_a_stale_revision(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            select_two(window, cx);

            // Another writer advances the store behind the workbench.
            let external = SchematicPatch::new(vec![
                PatchOp::set_instance_parameter("M1", "w", "2u").expect("op"),
            ])
            .apply(&SchematicStore::open(root.path(), "amp").expect("open"))
            .expect("external patch");
            let bumped = SchematicStore::save(root.path(), 1, &external).expect("external save");
            assert_eq!(bumped.revision(), 2);

            window.click("multi-field-model", cx);
            window.input("nmos9", cx);
            window.click("multi-apply", cx);

            let error = window
                .find("multi-error")
                .value()
                .expect("stale error")
                .to_string();
            assert!(error.contains("revision conflict"), "{error}");
        })
        .unwrap();

        // The whole transaction was rejected: the newer file survives and no
        // instance got the staged model.
        let on_disk = SchematicStore::open(root.path(), "amp").expect("reopen");
        assert_eq!(on_disk.revision(), 2);
        assert!(
            on_disk
                .instances()
                .values()
                .all(|instance| instance.model_or_value() != "nmos9")
        );
        assert_eq!(
            on_disk.instances()["M1"]
                .parameters()
                .get("w")
                .map(String::as_str),
            Some("2u")
        );
    }

    #[gpui_kit::test]
    fn symbol_pin_multi_edit_commits_one_revision(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_symbol_fixture();
        let workbench = Workbench::open_symbol(root.path(), "inv_sym").expect("open symbol");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("symbol-pin-0", cx);
            window.click_with_modifiers(
                "symbol-pin-1",
                gpui_kit::Modifiers {
                    shift: true,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(
                window.find("multi-status").value(),
                Some("2 symbol pins \u{00b7} 0 staged")
            );
            // A is at y=0, Y at y=-100.
            assert_eq!(window.find("multi-value-y").value(), Some("y: mixed"));
            // The symbol grid is 50 units: an off-grid edit is rejected...
            window.click("multi-field-y", cx);
            window.input("-40", cx);
            window.click("multi-apply", cx);
            let error = window
                .find("multi-error")
                .value()
                .expect("grid error")
                .to_string();
            assert!(error.contains("grid"), "{error}");
            // ...and an on-grid one commits (revert first: a rejected edit
            // keeps its text so it can be corrected).
            window.click("multi-field-revert-y", cx);
            window.click("multi-field-y", cx);
            window.input("-50", cx);
            window.click("multi-apply", cx);
            assert!(window.try_find("multi-error").is_none());
        })
        .unwrap();

        let stored = stored_symbol(root.path(), 2);
        assert_eq!(stored.pin("A").expect("A").position(), (0, -50));
        assert_eq!(stored.pin("Y").expect("Y").position(), (0, -50));
    }

    #[gpui_kit::test]
    fn layout_shape_multi_edit_commits_one_revision(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("layout-shape-0", cx);
            window.click_with_modifiers(
                "layout-shape-1",
                gpui_kit::Modifiers {
                    shift: true,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(
                window.find("multi-status").value(),
                Some("2 layout shapes \u{00b7} 0 staged")
            );
            assert_eq!(
                window.find("multi-value-layer").value(),
                Some("layer: mixed")
            );
            window.click("multi-field-layer", cx);
            window.input("9", cx);
            window.click("multi-apply", cx);
            assert!(window.try_find("multi-error").is_none());
        })
        .unwrap();

        // One revision, and both shapes now sit on layer 9.
        let stored = stored_layout(root.path(), 2);
        let layers: Vec<u16> = stored.cells["TOP"]
            .shapes
            .iter()
            .map(|shape| shape.layer)
            .collect();
        assert_eq!(
            layers.iter().filter(|layer| **layer == 9).count(),
            2,
            "{layers:?}"
        );
        assert!(!layers.contains(&1) && !layers.contains(&3), "{layers:?}");
    }

    #[gpui_kit::test]
    fn design_tokens_and_shell_chrome_render_headless(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let (window, _content) = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds {
                        origin: Point::default(),
                        size: size(px(ds::window::WIDE.0), px(ds::window::WIDE.1)),
                    })),
                    ..Default::default()
                },
                cx,
                |_, cx| cx.new(|_| Workbench::new(None, None)),
            )
            .expect("open test window")
        });

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);

            // The canvas region paints the canvas token (the only headless
            // assertion gpui-kit supports: it snapshots semantics, not pixels).
            assert_eq!(ds::canvas_background(), ink(palette.canvas));
            assert_ne!(ds::canvas_background(), ink(palette.panel));

            // Shell chrome: toolbar, tabbed sidebar, and status bar.
            assert!(window.find("toolbar").visible());
            assert_eq!(window.find("toolbar").role(), Some(Role::Toolbar));
            assert!(window.find("sidebar-tabs").visible());
            assert_eq!(window.find("sidebar-tab-hierarchy").selected(), Some(true));
            assert!(window.find("sidebar-tab-signals").visible());
            assert!(window.find("sidebar-tab-markers").visible());
            assert!(window.find("status-bar").visible());
            assert_eq!(window.find("status-zoom").value(), Some("zoom 100%"));

            // Empty state with clear copy when no project is open.
            assert!(window.find("canvas-empty").visible());
            assert!(window.find("sidebar-hierarchy-empty").visible());

            // Tab switching and the keyboard-shortcut overlay are real.
            window.click("sidebar-tab-signals", cx);
            assert!(window.find("sidebar-signals-empty").visible());
            window.click("help-toggle", cx);
            assert!(window.find("help-sheet").visible());
            window.click("help-close", cx);
            assert!(window.try_find("help-sheet").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn palette_places_a_device_at_the_last_canvas_position(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Click the canvas, then place a resistor from the palette.
            let grid = window.find("canvas-grid").bounds();
            let click = grid.origin + point(grid.size.width / 2.0, grid.size.height / 2.0);
            window.click("canvas-grid", cx);
            assert!(window.try_find("schematic-instance-R2").is_none());
            window.click("palette-r", cx);

            // The new instance is saved, selected, and anchored at the click.
            assert!(window.try_find("inspector-error").is_none());
            assert!(window.find("schematic-instance-R2").visible());
            let placed = window.find("schematic-instance-R2").bounds();
            assert!(
                (placed.origin.x - click.x).abs() < px(space.md)
                    && (placed.origin.y - click.y).abs() < px(space.md),
                "placed at {:?}, expected the click at {click:?}",
                placed.origin
            );
            assert_eq!(window.find("schematic-instance-R2").selected(), Some(true));
            assert_eq!(
                window.find("inspector-instance-name").value(),
                Some("name: R2")
            );

            // The in-memory history saves through the store: undo drops the
            // placed device at a new revision, redo puts it back.
            window.click("toolbar-undo", cx);
            assert!(window.try_find("schematic-instance-R2").is_none());
            assert_eq!(
                window.find("inspector-schematic-revision").value(),
                Some("revision: 3")
            );
            window.click("toolbar-redo", cx);
            assert!(window.find("schematic-instance-R2").visible());
            assert_eq!(
                window.find("inspector-schematic-revision").value(),
                Some("revision: 4")
            );
        })
        .unwrap();

        let stored = stored(root.path(), 4);
        assert!(stored.instances().contains_key("R2"));
        assert_eq!(stored.instances()["R2"].terminals(), ["R2_1", "R2_2"]);
    }

    #[gpui_kit::test]
    fn pin_to_pin_wiring_merges_nets_through_the_patch_path(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Arm M1's first pin, then connect it to R1's first pin.
            window.click("mode-wire", cx);
            window.click("schematic-pin-M1-0", cx);
            assert_eq!(
                window
                    .find("inspector-pending-pin")
                    .value()
                    .expect("pending wire hint"),
                "wire: M1.0 \u{2192} click a target pin (Esc cancels)"
            );
            window.click("schematic-pin-R1-0", cx);
            assert!(window.try_find("inspector-pending-pin").is_none());
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();

        // The store holds the merged net: both pins now name M1's net.
        let stored = stored(root.path(), 2);
        assert_eq!(
            stored.instances()["R1"].terminals()[0],
            stored.instances()["M1"].terminals()[0]
        );
    }

    #[gpui_kit::test]
    fn wiring_merges_every_terminal_of_the_target_net(cx: &mut TestAppContext) {
        let (root, window) = schematic_window(cx, merge_fixture());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("mode-wire", cx);
            window.click("schematic-pin-M1-0", cx);
            window.click("schematic-pin-R1-0", cx);
            assert!(window.try_find("inspector-merge-warning").is_none());
            assert!(window.try_find("inspector-error").is_none());
        })
        .unwrap();

        // Every pin that was on R1's `out` net moved to M1's `d` net, so the
        // shared net is not split by the merge.
        let stored = SchematicStore::open(root.path(), "merge").expect("reopen schematic");
        assert_eq!(stored.revision(), 2);
        let drain = stored.instances()["M1"].terminals()[0].clone();
        assert_eq!(stored.instances()["R1"].terminals()[0], drain);
        assert_eq!(stored.instances()["R2"].terminals()[0], drain);
    }

    #[gpui_kit::test]
    fn merging_into_ground_warns_and_cancel_changes_nothing(cx: &mut TestAppContext) {
        let (root, window) = schematic_window(cx, merge_fixture());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("mode-wire", cx);
            window.click("schematic-pin-R1-0", cx);
            window.render_frame(cx);
            assert!(window.find("inspector-pending-pin").visible());
            window.click("schematic-pin-R1-1", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("inspector-pending-pin").is_none(),
                "second pin click did not reach the pin"
            );
            assert_eq!(
                SchematicStore::open(root.path(), "merge")
                    .expect("reopen")
                    .revision(),
                1,
                "a warned merge must wait for confirmation"
            );
            let warning = window
                .find("inspector-merge-warning")
                .label()
                .expect("merge warning")
                .to_string();
            assert!(warning.contains("ground"), "{warning}");
            assert_eq!(
                window.find("inspector-merge-warning").role(),
                Some(Role::Alert),
                "the warning is an alert live region"
            );
            window.click("merge-cancel", cx);
            assert!(window.try_find("inspector-merge-warning").is_none());
        })
        .unwrap();

        // Cancelling left the store at its original revision.
        let stored = SchematicStore::open(root.path(), "merge").expect("reopen schematic");
        assert_eq!(stored.revision(), 1);
        assert_eq!(stored.instances()["R1"].terminals(), ["out", "gnd"]);
    }

    #[gpui_kit::test]
    fn confirmed_ground_merge_renames_the_whole_target_net(cx: &mut TestAppContext) {
        let (root, window) = schematic_window(cx, merge_fixture());

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("mode-wire", cx);
            window.click("schematic-pin-R1-0", cx);
            window.render_frame(cx);
            assert!(window.find("inspector-pending-pin").visible());
            window.click("schematic-pin-R1-1", cx);
            window.render_frame(cx);
            assert!(
                window.try_find("inspector-pending-pin").is_none(),
                "second pin click did not reach the pin"
            );
            assert_eq!(
                SchematicStore::open(root.path(), "merge")
                    .expect("reopen")
                    .revision(),
                1,
                "a warned merge must wait for confirmation"
            );
            assert!(window.find("inspector-merge-warning").visible());
            window.click("merge-confirm", cx);
            assert!(window.try_find("inspector-merge-warning").is_none());
        })
        .unwrap();

        let stored = SchematicStore::open(root.path(), "merge").expect("reopen schematic");
        assert_eq!(stored.instances()["R1"].terminals(), ["out", "out"]);
        assert_eq!(stored.instances()["R2"].terminals()[1], "out");
    }

    #[test]
    fn connect_pins_holds_a_warned_merge_for_confirmation() {
        let root = TempRoot::new();
        SchematicStore::save(root.path(), 0, &merge_fixture()).expect("save schematic");
        let mut workbench = Workbench::open_schematic(root.path(), "merge").expect("open");
        workbench.connect_pins(("R1".to_string(), 0), ("R1".to_string(), 1));
        let pending = workbench.pending_merge.as_ref().expect("pending merge");
        assert!(pending.warning.contains("ground"), "{}", pending.warning);
        // Nothing was saved while the warning waits.
        assert_eq!(
            SchematicStore::open(root.path(), "merge")
                .expect("reopen")
                .revision(),
            1
        );
        workbench.confirm_merge();
        assert!(workbench.pending_merge.is_none());
        assert_eq!(
            SchematicStore::open(root.path(), "merge")
                .expect("reopen")
                .revision(),
            2
        );
    }

    #[test]
    fn merge_warnings_cover_ground_supply_and_driven_nets() {
        let v1 = Instance::primitive(
            "V1",
            DeviceKind::VoltageSource,
            vec!["n1".into(), "0".into()],
            "1",
        )
        .expect("V1");
        let v2 = Instance::primitive(
            "V2",
            DeviceKind::VoltageSource,
            vec!["n2".into(), "0".into()],
            "1",
        )
        .expect("V2");
        let schematic = Schematic::new("warn")
            .expect("schematic")
            .with_instance(v1)
            .expect("add V1")
            .with_instance(v2)
            .expect("add V2");

        assert!(
            merge_warning(&schematic, "n1", "n2")
                .expect("two driven nets warn")
                .contains("driven")
        );
        assert!(
            merge_warning(&schematic, "n1", "0")
                .expect("ground warns")
                .contains("ground")
        );
        assert!(
            merge_warning(&schematic, "vdd", "gnd")
                .expect("supply to ground warns")
                .contains("shorting")
        );
        // Conventional net names are matched case-insensitively.
        assert!(merge_warning(&schematic, "n1", "GND").is_some());
        assert!(
            merge_warning(&schematic, "VDD", "Gnd")
                .expect("uppercase supply and mixed-case ground warn")
                .contains("shorting")
        );
        // A plain signal merge is safe.
        assert_eq!(merge_warning(&schematic, "n1", "n3"), None);
    }

    #[gpui_kit::test]
    fn check_imports_erc_violations_as_markers(cx: &mut TestAppContext) {
        // `floating` is a one-pin net with no port; `gnd` has a port.
        let resistor = Instance::primitive(
            "R1",
            DeviceKind::Resistor,
            vec!["floating".into(), "gnd".into()],
            "1k",
        )
        .expect("R1");
        let schematic = Schematic::new("check")
            .expect("schematic")
            .with_port("gnd")
            .expect("port")
            .with_instance(resistor)
            .expect("add R1");
        let (_root, window) = schematic_window(cx, schematic);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            window.click("toolbar-check", cx);
            assert_eq!(window.find("marker-count").value(), Some("1 of 1 markers"));
            let row = window
                .find("drc-marker-row-0")
                .label()
                .expect("marker row")
                .to_string();
            assert!(row.contains("floating_pin"), "{row}");
        })
        .unwrap();
    }

    #[test]
    fn erc_pin_directions_follow_the_device_model() {
        let mosfet = Master::Primitive(DeviceKind::Mosfet);
        assert_eq!(terminal_pin_name(&mosfet, 1), "g");
        assert_eq!(erc_pin_direction(&mosfet, 1), ErcPinDirection::Input);
        assert_eq!(
            erc_pin_direction(&mosfet, 0),
            ErcPinDirection::Bidirectional
        );
        let source = Master::Primitive(DeviceKind::VoltageSource);
        assert_eq!(erc_pin_direction(&source, 0), ErcPinDirection::Output);
        let subcircuit = Master::Subcircuit("inv".to_string());
        assert_eq!(terminal_pin_name(&subcircuit, 3), "t3");
        assert_eq!(erc_pin_direction(&subcircuit, 0), ErcPinDirection::Passive);
    }

    #[gpui_kit::test]
    fn shift_click_multi_selects_and_delete_removes_all(cx: &mut TestAppContext) {
        let (root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("schematic-instance-M1", cx);
            window.click_with_modifiers(
                "schematic-instance-R1",
                gpui_kit::Modifiers {
                    shift: true,
                    ..Default::default()
                },
                cx,
            );
            assert_eq!(window.find("schematic-instance-M1").selected(), Some(true));
            assert_eq!(window.find("schematic-instance-R1").selected(), Some(true));
            assert_eq!(
                window.find("inspector-multi-selection").value(),
                Some("2 instances selected")
            );
            // The ordered set keeps the most recent entry as primary.
            let primary = window
                .find("inspector-multi-R1")
                .value()
                .expect("R1 row")
                .to_string();
            assert!(primary.contains("primary"), "{primary}");
            let secondary = window
                .find("inspector-multi-M1")
                .value()
                .expect("M1 row")
                .to_string();
            assert!(!secondary.contains("primary"), "{secondary}");

            // Delete removes both in one revision-checked patch.
            window.press("delete", cx);
            assert!(window.try_find("schematic-instance-M1").is_none());
            assert!(window.try_find("schematic-instance-R1").is_none());
        })
        .unwrap();

        let stored = stored(root.path(), 2);
        assert!(stored.instances().is_empty());
    }

    #[gpui_kit::test]
    fn rubber_band_selects_instances_inside_the_band(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // Band from just outside M1 to just outside R1, in window
            // coordinates so it holds at any fitted zoom.
            let m1 = window.find("schematic-instance-M1").bounds();
            let r1 = window.find("schematic-instance-R1").bounds();
            let from = point(m1.origin.x - px(space.md), m1.origin.y - px(space.md));
            let to = point(
                r1.origin.x + r1.size.width + px(space.md),
                r1.origin.y + r1.size.height + px(space.md),
            );
            window.drag(from, to, cx);

            assert_eq!(window.find("schematic-instance-M1").selected(), Some(true));
            assert_eq!(window.find("schematic-instance-R1").selected(), Some(true));
            assert_eq!(
                window.find("inspector-multi-selection").value(),
                Some("2 instances selected")
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn arrow_nudge_moves_a_layout_shape_through_the_store(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let root = root_with_layout_fixture();
        let workbench = Workbench::open_layout(root.path(), "chip").expect("open layout");
        let (window, _content) = open_workbench(cx, workbench);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            window.click("layout-shape-0", cx);
            window.click("mode-move", cx);
            window.press("right", cx);
            assert!(window.try_find("inspector-error").is_none());
            assert_eq!(
                window.find("inspector-layout-revision").value(),
                Some("revision: 2")
            );
        })
        .unwrap();

        let stored = stored_layout(root.path(), 2);
        assert_eq!(
            stored.cells["TOP"].shapes[0].geometry,
            Geometry::Rectangle(LayoutRect::new(110, 100, 310, 200).unwrap())
        );
    }

    #[gpui_kit::test]
    fn zoom_buttons_and_arrow_pan_update_the_canvas_state(cx: &mut TestAppContext) {
        let (_root, window) = editable_window(cx);

        cx.update_window(window, |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);

            // The schematic opens fitted to the scene bounds.
            let fitted = window
                .find("status-zoom")
                .value()
                .expect("zoom figure")
                .to_string();
            let percent = |window: &Window| -> u32 {
                window
                    .find("status-zoom")
                    .value()
                    .expect("zoom figure")
                    .trim_start_matches("zoom ")
                    .trim_end_matches('%')
                    .parse()
                    .expect("numeric zoom")
            };
            let initial = percent(window);
            let before = window.find("schematic-instance-M1").bounds();

            window.click("zoom-in", cx);
            assert!(percent(window) > initial);
            let zoomed = window.find("schematic-instance-M1").bounds();
            assert!(zoomed.size.width > before.size.width);

            // Refocus the shell (the button took focus), then pan.
            window.click("schematic-instance-M1", cx);
            window.press("right", cx);
            let panned = window.find("schematic-instance-M1").bounds();
            assert!(panned.origin.x > zoomed.origin.x);

            window.click("zoom-fit", cx);
            assert_eq!(window.find("status-zoom").value(), Some(fitted.as_str()));
        })
        .unwrap();
    }
}
